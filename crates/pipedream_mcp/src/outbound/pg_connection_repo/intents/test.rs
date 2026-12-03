use super::*;
use crate::domain::models::PipedreamConnection;
use crate::domain::ports::ConnectionStore;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;

const OWNER: &str = "macro|owner@example.com";
const OTHER: &str = "macro|other@example.com";

fn user(id: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(id).unwrap().into_owned()
}

fn intent(who: &str, kind: IntentKind, now: DateTime<Utc>) -> ConnectionIntent {
    ConnectionIntent {
        id: Uuid::now_v7(),
        user_id: user(who),
        app_slug: "hubspot".into(),
        kind,
        purpose: (kind == IntentKind::Connect).then_some(ConnectionPurpose::OneTimeImport),
        created_at: now,
        expires_at: now + Duration::minutes(30),
        confirmed_at: None,
        used_at: None,
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("users", "other_user"))
)]
async fn an_intent_is_only_its_persons_and_is_used_once(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool);
    let now = Utc::now();
    let connect = intent(OWNER, IntentKind::Connect, now);
    repo.create(&connect, 20).await.unwrap();

    // Another person cannot read, confirm or use it.
    assert!(
        repo.intent(connect.id, &user(OTHER))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        repo.confirm(connect.id, &user(OTHER), ConnectionPurpose::Keep, now)
            .await
            .unwrap()
            .is_none()
    );
    // A connect cannot be used before the person confirmed it.
    assert!(
        repo.consume(
            connect.id,
            &user(OWNER),
            IntentKind::Connect,
            "hubspot",
            now
        )
        .await
        .unwrap()
        .is_none()
    );
    let confirmed = repo
        .confirm(connect.id, &user(OWNER), ConnectionPurpose::Keep, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(confirmed.purpose, Some(ConnectionPurpose::Keep));
    // Not for another app, and not as a disconnect.
    assert!(
        repo.consume(connect.id, &user(OWNER), IntentKind::Connect, "notion", now)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        repo.consume(
            connect.id,
            &user(OWNER),
            IntentKind::Disconnect,
            "hubspot",
            now
        )
        .await
        .unwrap()
        .is_none()
    );
    assert!(
        repo.consume(
            connect.id,
            &user(OWNER),
            IntentKind::Connect,
            "hubspot",
            now
        )
        .await
        .unwrap()
        .is_some()
    );
    // Once only.
    assert!(
        repo.consume(
            connect.id,
            &user(OWNER),
            IntentKind::Connect,
            "hubspot",
            now
        )
        .await
        .unwrap()
        .is_none()
    );

    // An expired one finishes nothing.
    let disconnect = intent(OWNER, IntentKind::Disconnect, now);
    repo.create(&disconnect, 20).await.unwrap();
    let later = now + Duration::minutes(31);
    assert!(
        repo.consume(
            disconnect.id,
            &user(OWNER),
            IntentKind::Disconnect,
            "hubspot",
            later
        )
        .await
        .unwrap()
        .is_none()
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("users", "other_user"))
)]
async fn each_person_may_ask_a_limited_number_an_hour(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool);
    let now = Utc::now();
    for _ in 0..3 {
        repo.create(&intent(OWNER, IntentKind::Connect, now), 3)
            .await
            .unwrap();
    }
    assert!(matches!(
        repo.create(&intent(OWNER, IntentKind::Connect, now), 3)
            .await,
        Err(IntentError::RateLimited)
    ));
    // Another person has their own count, and an hour later it resets.
    repo.create(&intent(OTHER, IntentKind::Connect, now), 3)
        .await
        .unwrap();
    repo.create(
        &intent(OWNER, IntentKind::Connect, now + Duration::minutes(61)),
        3,
    )
    .await
    .unwrap();
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("users"))
)]
async fn a_connection_is_kept_unless_set_otherwise(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool);
    repo.save(&PipedreamConnection {
        user_id: user(OWNER),
        app_slug: "hubspot".into(),
        server_name: "HubSpot".into(),
        account_id: "ca_1".into(),
        enabled: true,
        provider: crate::domain::models::ConnectionProvider::Pipedream,
    })
    .await
    .unwrap();
    let owner = user(OWNER);
    assert_eq!(
        repo.purposes(&owner).await.unwrap().get("hubspot"),
        Some(&ConnectionPurpose::Keep)
    );
    repo.set_purpose(&owner, "hubspot", ConnectionPurpose::OneTimeImport)
        .await
        .unwrap();
    assert_eq!(
        repo.purposes(&owner).await.unwrap().get("hubspot"),
        Some(&ConnectionPurpose::OneTimeImport)
    );
    // A reconnect (save again) keeps the purpose recorded for it.
    repo.save(&PipedreamConnection {
        user_id: owner.clone(),
        app_slug: "hubspot".into(),
        server_name: "HubSpot".into(),
        account_id: "ca_2".into(),
        enabled: true,
        provider: crate::domain::models::ConnectionProvider::Pipedream,
    })
    .await
    .unwrap();
    assert_eq!(
        repo.purposes(&owner).await.unwrap().get("hubspot"),
        Some(&ConnectionPurpose::OneTimeImport)
    );
}

/// Only one-time connections are listed, and one is deleted only while it
/// is unchanged since it was listed: a reconnect, a purpose kept by the
/// person, or a newer account keeps it.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("users", "other_user"))
)]
async fn a_one_time_connection_is_deleted_only_as_it_was_listed(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool);
    for (who, slug, account) in [(OWNER, "hubspot", "ca_1"), (OTHER, "notion", "ca_2")] {
        repo.save(&PipedreamConnection {
            user_id: user(who),
            app_slug: slug.into(),
            server_name: slug.into(),
            account_id: account.into(),
            enabled: true,
            provider: crate::domain::models::ConnectionProvider::Pipedream,
        })
        .await
        .unwrap();
    }
    repo.set_purpose(&user(OWNER), "hubspot", ConnectionPurpose::OneTimeImport)
        .await
        .unwrap();

    let listed = repo.one_time_connections(10).await.unwrap();
    assert_eq!(listed.len(), 1, "a kept connection is never listed");
    let hubspot = listed[0].clone();
    assert_eq!(
        (
            hubspot.user_id.as_ref(),
            hubspot.app_slug.as_str(),
            hubspot.account_id.as_str()
        ),
        (OWNER, "hubspot", "ca_1")
    );

    // Changed since it was listed: the person set it again, so it stays.
    repo.set_purpose(&user(OWNER), "hubspot", ConnectionPurpose::OneTimeImport)
        .await
        .unwrap();
    assert!(!repo.delete_one_time(&hubspot).await.unwrap());
    // Another account under the listed time also stays.
    let relisted = repo.one_time_connections(10).await.unwrap()[0].clone();
    let other_account = OneTimeConnection {
        account_id: "ca_9".into(),
        ..relisted.clone()
    };
    assert!(!repo.delete_one_time(&other_account).await.unwrap());
    // Kept on purpose: never deleted.
    repo.set_purpose(&user(OWNER), "hubspot", ConnectionPurpose::Keep)
        .await
        .unwrap();
    assert!(!repo.delete_one_time(&relisted).await.unwrap());

    repo.set_purpose(&user(OWNER), "hubspot", ConnectionPurpose::OneTimeImport)
        .await
        .unwrap();
    let current = repo.one_time_connections(10).await.unwrap()[0].clone();
    assert!(
        repo.disconnected_after_import(&user(OWNER))
            .await
            .unwrap()
            .is_empty(),
        "nothing disconnected yet"
    );
    assert!(repo.delete_one_time(&current).await.unwrap());
    assert!(repo.load(&user(OWNER), "hubspot").await.unwrap().is_none());
    assert!(repo.load(&user(OTHER), "notion").await.unwrap().is_some());

    // The person's list says it was disconnected after its import, and
    // only theirs.
    let gone = repo.disconnected_after_import(&user(OWNER)).await.unwrap();
    assert_eq!(gone.len(), 1);
    assert_eq!(
        (gone[0].app_slug.as_str(), gone[0].server_name.as_str()),
        ("hubspot", "hubspot")
    );
    assert!(
        repo.disconnected_after_import(&user(OTHER))
            .await
            .unwrap()
            .is_empty()
    );
    // Connected again, it is no longer listed as disconnected.
    repo.save(&PipedreamConnection {
        user_id: user(OWNER),
        app_slug: "hubspot".into(),
        server_name: "HubSpot".into(),
        account_id: "ca_3".into(),
        enabled: true,
        provider: crate::domain::models::ConnectionProvider::Pipedream,
    })
    .await
    .unwrap();
    assert!(
        repo.disconnected_after_import(&user(OWNER))
            .await
            .unwrap()
            .is_empty()
    );
}
