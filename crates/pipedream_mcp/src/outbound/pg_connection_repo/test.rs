use super::*;
use macro_db_migrator::MACRO_DB_MIGRATIONS;

const USER: &str = "macro|owner@example.com";

fn connection(app_slug: &str) -> PipedreamConnection {
    PipedreamConnection {
        user_id: MacroUserIdStr::parse_from_str(USER).unwrap().into_owned(),
        app_slug: app_slug.to_owned(),
        server_name: app_slug.to_owned(),
        account_id: format!("apn_{app_slug}"),
        enabled: true,
        provider: crate::domain::models::ConnectionProvider::Pipedream,
    }
}

/// Overlays an app the way upstream's seed did. Here no app is overlaid once
/// every migration has run, so a test of the overlay rule adds its own row.
async fn overlay_sentry(pool: &PgPool) {
    sqlx::query(
        "INSERT INTO mcp_overlays (app_slug, server_url) VALUES ('sentry', 'https://mcp.sentry.dev/mcp')",
    )
    .execute(pool)
    .await
    .unwrap();
}

/// `sentry` is overlaid and `google_sheets` is not: a Pipedream
/// row for an overlaid app is invisible to every read, so no consumer can
/// reach the app through Pipedream.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("users"))
)]
async fn reads_never_return_connections_to_overlaid_apps(pool: PgPool) {
    overlay_sentry(&pool).await;
    let repo = PgConnectionRepo::new(pool);
    let user = connection("sentry").user_id;
    repo.save(&connection("sentry")).await.unwrap();
    repo.save(&connection("google_sheets")).await.unwrap();

    let listed: Vec<String> = repo
        .list(&user)
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.app_slug)
        .collect();
    assert_eq!(listed, ["google_sheets"]);
    assert!(repo.load(&user, "sentry").await.unwrap().is_none());
    assert!(repo.load(&user, "google_sheets").await.unwrap().is_some());
    assert!(
        repo.list_enabled_for_app("sentry")
            .await
            .unwrap()
            .is_empty()
    );

    assert_eq!(
        repo.overlay("sentry").await.unwrap().map(|o| o.server_url),
        Some("https://mcp.sentry.dev/mcp".to_owned())
    );
    assert!(repo.overlay("google_sheets").await.unwrap().is_none());
    assert!(
        repo.overlays()
            .await
            .unwrap()
            .iter()
            .any(|o| o.app_slug == "sentry")
    );
}

/// Overlays hide Pipedream grants, not Connect's: a user on Connect alone
/// gets `sentry` through their Connect row.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("users"))
)]
async fn reads_return_connect_connections_to_overlaid_apps(pool: PgPool) {
    overlay_sentry(&pool).await;
    let repo = PgConnectionRepo::new(pool);
    let user = connection("sentry").user_id;
    repo.save(&PipedreamConnection {
        provider: crate::domain::models::ConnectionProvider::Connect,
        ..connection("sentry")
    })
    .await
    .unwrap();

    assert_eq!(repo.list(&user).await.unwrap().len(), 1);
    assert!(repo.load(&user, "sentry").await.unwrap().is_some());
    assert_eq!(repo.list_enabled_for_app("sentry").await.unwrap().len(), 1);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("users"))
)]
async fn connections_are_deleted_with_their_user(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool.clone());
    repo.save(&connection("granola")).await.unwrap();
    sqlx::query!(r#"DELETE FROM "User" WHERE id = $1"#, USER)
        .execute(&pool)
        .await
        .unwrap();
    // Background sync lists enabled connections; an orphan would be set up forever.
    assert!(
        repo.list_enabled_for_app("granola")
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("users"))
)]
async fn connections_follow_a_renamed_user(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool.clone());
    repo.save(&connection("granola")).await.unwrap();
    let renamed = "macro|renamed@example.com";
    sqlx::query!(r#"UPDATE "User" SET id = $1 WHERE id = $2"#, renamed, USER)
        .execute(&pool)
        .await
        .unwrap();
    let listed = repo.list_enabled_for_app("granola").await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].user_id.as_ref(), renamed);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn connections_require_an_existing_user(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool);
    assert!(repo.save(&connection("granola")).await.is_err());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("users"))
)]
#[expect(clippy::disallowed_methods, reason = "fixture writes")]
async fn an_inbox_account_is_known_as_a_mail_account(pool: PgPool) {
    let link = "019a0000-0000-7000-8000-0000000000aa";
    sqlx::query(
        "INSERT INTO email_links (id, macro_id, fusionauth_user_id, email_address, provider)
        VALUES ($1::uuid, $2, 'fa-owner', 'owner@example.com', 'GMAIL')",
    )
    .bind(link)
    .bind(USER)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO email_link_composio_accounts (link_id, toolkit, connected_account_id, composio_user_id, status)
        VALUES ($1::uuid, 'gmail', 'ca_inbox', 'macro-mail', 'active')",
    )
    .bind(link)
    .execute(&pool)
    .await
    .unwrap();
    let repo = PgConnectionRepo::new(pool);

    assert!(repo.is_mail_account("ca_inbox").await.unwrap());
    assert!(!repo.is_mail_account("ca_notion").await.unwrap());
}

/// A provider account belongs to the grant it was recorded with: a newer
/// grant does not inherit it, and disconnecting removes it.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("users"))
)]
async fn provider_accounts_follow_their_grant(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool);
    let record = connection("highlevel_mcp");
    let user = record.user_id.clone();
    repo.save_with_provider_account(&record, Some("loc_one"))
        .await
        .unwrap();
    assert!(repo.load(&user, "highlevel_mcp").await.unwrap().is_some());
    assert_eq!(
        repo.provider_account(&user, "highlevel_mcp", "apn_highlevel_mcp")
            .await
            .unwrap()
            .as_deref(),
        Some("loc_one")
    );
    assert_eq!(
        repo.provider_account(&user, "highlevel_mcp", "apn_newer")
            .await
            .unwrap(),
        None
    );

    repo.delete(&user, "highlevel_mcp").await.unwrap();
    assert_eq!(
        repo.provider_account(&user, "highlevel_mcp", "apn_highlevel_mcp")
            .await
            .unwrap(),
        None
    );
}

/// The connection and its provider account are written together: a
/// connection for a user who does not exist fails, and leaves no account.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_failed_connection_save_records_no_provider_account(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool);
    let record = connection("highlevel_mcp");
    assert!(
        repo.save_with_provider_account(&record, Some("loc_one"))
            .await
            .is_err()
    );
    assert_eq!(
        repo.provider_account(&record.user_id, "highlevel_mcp", "apn_highlevel_mcp")
            .await
            .unwrap(),
        None
    );
}

/// Rows written before the provider column, and by services that predate
/// it, are Pipedream's; a Connect row round-trips its provider.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("users"))
)]
async fn provider_defaults_to_pipedream_and_round_trips_connect(pool: PgPool) {
    sqlx::query!(
        "INSERT INTO pipedream_mcp_connections (user_id, app_slug, server_name, account_id)
         VALUES ($1, 'linear', 'Linear', 'apn_linear')",
        USER,
    )
    .execute(&pool)
    .await
    .unwrap();
    let repo = PgConnectionRepo::new(pool);
    let user = connection("linear").user_id;

    let legacy = repo.load(&user, "linear").await.unwrap().unwrap();
    assert_eq!(legacy.provider, ConnectionProvider::Pipedream);

    let connect = PipedreamConnection {
        account_id: "google_sheets".into(),
        provider: ConnectionProvider::Connect,
        ..connection("google_sheets")
    };
    repo.save(&connect).await.unwrap();
    assert_eq!(
        repo.load(&user, "google_sheets").await.unwrap(),
        Some(connect)
    );
}

/// GitHub stays on the connection provider here: upstream's overlay row for
/// `github` is removed by a later migration, so with every migration applied
/// an existing GitHub connection is still loaded, listed and found for the
/// app, and no overlay answers for it.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("users"))
)]
async fn an_existing_github_connection_is_read_and_listed(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool);
    let user = connection("github").user_id;
    repo.save(&connection("github")).await.unwrap();

    let listed: Vec<String> = repo
        .list(&user)
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.app_slug)
        .collect();
    assert_eq!(listed, ["github"]);
    let loaded = repo.load(&user, "github").await.unwrap().expect("loaded");
    assert_eq!(loaded.account_id, "apn_github");
    assert_eq!(repo.list_enabled_for_app("github").await.unwrap().len(), 1);

    assert!(repo.overlay("github").await.unwrap().is_none());
    assert!(
        !repo
            .overlays()
            .await
            .unwrap()
            .iter()
            .any(|o| o.app_slug == "github")
    );
}

/// Every connection stays on the connection provider here: with every
/// migration applied no app is overlaid, so existing connections to apps
/// upstream's seed overlaid (asana, stripe, sentry) are still loaded, listed
/// and found for the app.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("users"))
)]
async fn no_app_is_overlaid_and_formerly_overlaid_connections_are_read(pool: PgPool) {
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM mcp_overlays")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);

    let repo = PgConnectionRepo::new(pool);
    assert!(repo.overlays().await.unwrap().is_empty());
    let user = connection("asana").user_id;
    for app in ["asana", "stripe", "sentry"] {
        repo.save(&connection(app)).await.unwrap();
    }

    let listed: Vec<String> = repo
        .list(&user)
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.app_slug)
        .collect();
    assert_eq!(listed, ["asana", "sentry", "stripe"]);
    for app in ["asana", "stripe", "sentry"] {
        let loaded = repo.load(&user, app).await.unwrap().expect("loaded");
        assert_eq!(loaded.account_id, format!("apn_{app}"));
        assert_eq!(repo.list_enabled_for_app(app).await.unwrap().len(), 1);
        assert!(repo.overlay(app).await.unwrap().is_none());
    }
}
