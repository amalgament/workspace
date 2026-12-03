use super::connect::{
    self, ConnectActor, ConnectError, GmailProfile, OutlookIdentity, connect_gmail, connect_outlook,
};
use super::poll::failure_delay;
use super::{Toolkit, store};
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::models::{
    ConnectStart, MacroUserIdStr as PdUser, PipedreamAccount, PipedreamConnection,
};
use pipedream_mcp::domain::ports::{PipedreamConnect, StartConnectionError};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

#[test]
fn failures_double_the_interval_up_to_a_day() {
    assert_eq!(failure_delay(3600, 1, None), 7200);
    assert_eq!(failure_delay(3600, 2, None), 14400);
    assert_eq!(failure_delay(3600, 5, None), 86400);
    assert_eq!(failure_delay(3600, 40, None), 86400);
    assert_eq!(failure_delay(60, 3, None), 480);
}

#[test]
fn a_rate_limit_waits_what_the_provider_asked() {
    assert_eq!(failure_delay(3600, 4, Some(Duration::from_secs(30))), 30);
    assert_eq!(failure_delay(3600, 1, Some(Duration::ZERO)), 1);
    assert_eq!(
        failure_delay(3600, 1, Some(Duration::from_secs(10 * 86400))),
        86400
    );
}

/// Composio as far as completing a connection reads it: one account.
struct OneAccount(PipedreamAccount);

impl PipedreamConnect for OneAccount {
    fn external_user_id(&self, user: &PdUser<'static>) -> String {
        format!("composio-{user}")
    }
    async fn start_connection(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<ConnectStart, StartConnectionError> {
        unreachable!("not started in these tests")
    }
    async fn get_account(&self, account_id: &str) -> anyhow::Result<Option<PipedreamAccount>> {
        Ok((self.0.id == account_id).then(|| self.0.clone()))
    }
    async fn list_accounts(&self, _: &str, _: &str) -> anyhow::Result<Vec<PipedreamAccount>> {
        Ok(vec![self.0.clone()])
    }
    async fn delete_account(&self, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
}

fn account(id: &str, user: Option<&str>, app: &str) -> PipedreamAccount {
    PipedreamAccount {
        id: id.to_owned(),
        external_user_id: user.map(str::to_owned),
        app_slug: app.to_owned(),
        app_name: app.to_owned(),
        healthy: true,
        created_at: None,
    }
}

pub(super) fn connect_actor(email: &str) -> ConnectActor {
    ConnectActor {
        macro_id: MacroUserIdStr::try_from(format!("macro|{email}")).unwrap(),
        fusion_user_id: Uuid::now_v7().to_string(),
    }
}

pub(super) fn connection(
    actor: &ConnectActor,
    account_id: &str,
    toolkit: Toolkit,
) -> PipedreamConnection {
    PipedreamConnection {
        user_id: actor.macro_id.clone(),
        app_slug: toolkit.slug().to_owned(),
        server_name: toolkit.slug().to_owned(),
        account_id: account_id.to_owned(),
        enabled: true,
        provider: Default::default(),
    }
}

pub(super) async fn insert_user(db: &PgPool, actor: &ConnectActor) {
    let email = actor.macro_id.email_str().to_string();
    let id: Uuid = actor.fusion_user_id.parse().unwrap();
    sqlx::query!(
        "INSERT INTO macro_user (id,username,email,stripe_customer_id) VALUES ($1,$2,$3,$4)",
        id,
        actor.macro_id.as_ref(),
        email,
        format!("cus_{id}")
    )
    .execute(db)
    .await
    .unwrap();
    sqlx::query!(
        r#"INSERT INTO "User" (id,email,macro_user_id) VALUES ($1,$2,$3)"#,
        actor.macro_id.as_ref(),
        email,
        id
    )
    .execute(db)
    .await
    .unwrap();
}

#[tokio::test]
async fn completing_requires_the_callers_active_account_for_the_toolkit() {
    let actor = connect_actor("owner@example.com");
    let mine = OneAccount(account(
        "ca_1",
        Some(&format!("composio-{}", actor.macro_id)),
        "gmail",
    ));
    let verified = connect::verify_account(&mine, &actor, Toolkit::Gmail, "ca_1")
        .await
        .unwrap();
    assert_eq!(verified.account_id, "ca_1");

    let wrong_toolkit = connect::verify_account(&mine, &actor, Toolkit::Outlook, "ca_1").await;
    assert!(matches!(wrong_toolkit, Err(ConnectError::NotFound)));

    let someone_else = OneAccount(account(
        "ca_1",
        Some("composio-macro|x@example.com"),
        "gmail",
    ));
    let foreign = connect::verify_account(&someone_else, &actor, Toolkit::Gmail, "ca_1").await;
    assert!(matches!(foreign, Err(ConnectError::NotFound)));

    let pending = connect::verify_account(&mine, &actor, Toolkit::Gmail, "ca_pending").await;
    assert!(matches!(pending, Err(ConnectError::NotFound)));
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn gmail_connects_once_and_reconnects_to_the_same_link(db: PgPool) {
    let actor = connect_actor("owner@example.com");
    insert_user(&db, &actor).await;
    let profile = GmailProfile {
        email: "owner@example.com".into(),
        history_id: "123".into(),
    };
    let first = connect_gmail(
        &db,
        &actor,
        &connection(&actor, "ca_1", Toolkit::Gmail),
        "cu_1",
        &profile,
    )
    .await
    .unwrap();
    assert!(first.created);
    assert_eq!(first.replaced_account, None);
    let accounts = store::accounts_for_link(&db, first.link.id).await.unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].connected_account_id, "ca_1");
    let history = sqlx::query_scalar!(
        "SELECT history_id FROM email_gmail_histories WHERE link_id = $1",
        first.link.id
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(history, "123");

    store::pause_for_reauth(&db, first.link.id).await.unwrap();
    let second = connect_gmail(
        &db,
        &actor,
        &connection(&actor, "ca_2", Toolkit::Gmail),
        "cu_1",
        &profile,
    )
    .await
    .unwrap();
    assert!(!second.created);
    assert_eq!(second.link.id, first.link.id);
    assert_eq!(second.replaced_account.as_deref(), Some("ca_1"));
    let policy = sqlx::query!(
        "SELECT paused_reason, consecutive_failures FROM email_link_sync_policy WHERE link_id = $1",
        first.link.id
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(policy.paused_reason, None);
    let status = sqlx::query_scalar!(
        "SELECT status FROM email_link_composio_accounts WHERE link_id = $1",
        first.link.id
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(status, "active");
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn reconnecting_a_queued_account_cancels_its_old_deletion(db: PgPool) {
    let actor = connect_actor("owner@example.com");
    insert_user(&db, &actor).await;
    let profile = GmailProfile {
        email: "owner@example.com".into(),
        history_id: "123".into(),
    };
    connect_gmail(
        &db,
        &actor,
        &connection(&actor, "ca_1", Toolkit::Gmail),
        "cu_1",
        &profile,
    )
    .await
    .unwrap();
    connect_gmail(
        &db,
        &actor,
        &connection(&actor, "ca_2", Toolkit::Gmail),
        "cu_1",
        &profile,
    )
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO composio_account_deletions (connected_account_id) VALUES ($1)",
        "ca_1",
    )
    .execute(&db)
    .await
    .unwrap();

    connect_gmail(
        &db,
        &actor,
        &connection(&actor, "ca_1", Toolkit::Gmail),
        "cu_1",
        &profile,
    )
    .await
    .unwrap();
    let queued = sqlx::query_scalar!(
        "SELECT connected_account_id FROM composio_account_deletions WHERE connected_account_id = $1",
        "ca_1",
    )
    .fetch_optional(&db)
    .await
    .unwrap();
    assert!(queued.is_none());
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn retry_never_deletes_an_account_backing_an_active_link(db: PgPool) {
    let actor = connect_actor("owner@example.com");
    insert_user(&db, &actor).await;
    let profile = GmailProfile {
        email: "owner@example.com".into(),
        history_id: "123".into(),
    };
    connect_gmail(
        &db,
        &actor,
        &connection(&actor, "ca_active", Toolkit::Gmail),
        "cu_1",
        &profile,
    )
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO composio_account_deletions (connected_account_id) VALUES ($1)",
        "ca_active",
    )
    .execute(&db)
    .await
    .unwrap();

    let composio = OneAccount(account("ca_active", None, "gmail"));
    assert_eq!(
        super::deletions::retry_due(&composio, &db).await.unwrap(),
        0
    );
    let queued = sqlx::query_scalar!(
        "SELECT connected_account_id FROM composio_account_deletions WHERE connected_account_id = $1",
        "ca_active",
    )
    .fetch_optional(&db)
    .await
    .unwrap();
    assert!(queued.is_none());
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn another_users_mailbox_is_refused(db: PgPool) {
    let owner = connect_actor("owner@example.com");
    let other = connect_actor("other@example.com");
    insert_user(&db, &owner).await;
    insert_user(&db, &other).await;
    let profile = GmailProfile {
        email: "shared@example.com".into(),
        history_id: "1".into(),
    };
    connect_gmail(
        &db,
        &owner,
        &connection(&owner, "ca_1", Toolkit::Gmail),
        "cu_1",
        &profile,
    )
    .await
    .unwrap();
    let refused = connect_gmail(
        &db,
        &other,
        &connection(&other, "ca_2", Toolkit::Gmail),
        "cu_2",
        &profile,
    )
    .await;
    assert!(matches!(refused, Err(ConnectError::Conflict(_))));
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_inbox_delegate_cannot_replace_the_owners_composio_account(db: PgPool) {
    let owner = connect_actor("owner@example.com");
    let delegate = connect_actor("delegate@example.com");
    insert_user(&db, &owner).await;
    insert_user(&db, &delegate).await;
    let profile = GmailProfile {
        email: "shared@example.com".into(),
        history_id: "1".into(),
    };
    let original = connect_gmail(
        &db,
        &owner,
        &connection(&owner, "ca_owner", Toolkit::Gmail),
        "cu_owner",
        &profile,
    )
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO macro_user_links (primary_macro_id, child_macro_id, link_id) VALUES ($1, $2, $3)",
        delegate.macro_id.as_ref(),
        owner.macro_id.as_ref(),
        original.link.id,
    )
    .execute(&db)
    .await
    .unwrap();

    let refused = connect_gmail(
        &db,
        &delegate,
        &connection(&delegate, "ca_delegate", Toolkit::Gmail),
        "cu_delegate",
        &profile,
    )
    .await;
    assert!(matches!(refused, Err(ConnectError::Conflict(_))));
    let accounts = store::accounts_for_link(&db, original.link.id)
        .await
        .unwrap();
    assert_eq!(accounts[0].connected_account_id, "ca_owner");
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn outlook_starts_its_import_without_subscriptions(db: PgPool) {
    let actor = connect_actor("owner@example.com");
    insert_user(&db, &actor).await;
    let connected = connect_outlook(
        &db,
        &actor,
        &connection(&actor, "ca_o", Toolkit::Outlook),
        "cu_1",
        &OutlookIdentity {
            email: "owner@example.com".into(),
            mailbox_id: "graph-user".into(),
        },
    )
    .await
    .unwrap();
    let link = connected.link.id;
    let facts = sqlx::query!(
        r#"SELECT
            (SELECT count(*) FROM email_sync_streams WHERE link_id = $1 AND kind = 'folder_catalog') AS "catalog!",
            (SELECT count(*) FROM email_mailbox_watch_work WHERE link_id = $1) AS "watches!",
            (SELECT count(*) FROM calendar_accounts WHERE email_link_id = $1 AND provider = 'outlook') AS "calendars!",
            (SELECT count(*) FROM email_link_microsoft_scopes s JOIN email_links l ON l.id = s.link_id
                WHERE s.link_id = $1 AND s.grant_generation = l.grant_generation
                AND s.granted_scopes @> ARRAY['Calendars.ReadWrite']) AS "scopes!""#,
        link
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(facts.catalog, 1);
    assert_eq!(facts.watches, 0);
    assert_eq!(facts.calendars, 1);
    assert_eq!(facts.scopes, 1);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn polls_are_claimed_once_and_back_off(db: PgPool) {
    let actor = connect_actor("owner@example.com");
    insert_user(&db, &actor).await;
    let link = connect_gmail(
        &db,
        &actor,
        &connection(&actor, "ca_1", Toolkit::Gmail),
        "cu_1",
        &GmailProfile {
            email: "owner@example.com".into(),
            history_id: "1".into(),
        },
    )
    .await
    .unwrap()
    .link
    .id;

    let claimed = store::claim_due_gmail_polls(&db, 10, Duration::from_secs(900))
        .await
        .unwrap();
    assert_eq!(claimed, vec![link]);
    let again = store::claim_due_gmail_polls(&db, 10, Duration::from_secs(900))
        .await
        .unwrap();
    assert!(again.is_empty(), "a claimed poll is held for its lease");

    store::record_poll_failure(&db, link, None).await.unwrap();
    store::record_poll_failure(&db, link, None).await.unwrap();
    let wait = sqlx::query_scalar!(
        r#"SELECT extract(epoch FROM next_poll_at - now())::float8 AS "wait!"
        FROM email_link_sync_policy WHERE link_id = $1"#,
        link
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert!(
        (14000.0..=14400.0).contains(&wait),
        "two failures wait 4 h, waited {wait}"
    );

    store::record_poll_success(&db, link).await.unwrap();
    let schedules = store::schedules_for_user(&db, actor.macro_id.as_ref())
        .await
        .unwrap();
    assert_eq!(schedules.len(), 1);
    assert!(schedules[0].last_synced_at.is_some());
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn refresh_makes_the_link_due_once_a_minute(db: PgPool) {
    let actor = connect_actor("owner@example.com");
    insert_user(&db, &actor).await;
    let link = connect_gmail(
        &db,
        &actor,
        &connection(&actor, "ca_1", Toolkit::Gmail),
        "cu_1",
        &GmailProfile {
            email: "owner@example.com".into(),
            history_id: "1".into(),
        },
    )
    .await
    .unwrap()
    .link
    .id;
    store::record_poll_success(&db, link).await.unwrap();
    assert!(
        store::claim_due_gmail_polls(&db, 10, Duration::from_secs(900))
            .await
            .unwrap()
            .is_empty()
    );

    assert_eq!(
        store::request_refresh(&db, link).await.unwrap(),
        store::RefreshOutcome::Refreshed
    );
    assert_eq!(
        store::claim_due_gmail_polls(&db, 10, Duration::from_secs(900))
            .await
            .unwrap(),
        vec![link]
    );
    assert_eq!(
        store::request_refresh(&db, link).await.unwrap(),
        store::RefreshOutcome::Throttled
    );
    assert_eq!(
        store::request_refresh(&db, Uuid::now_v7()).await.unwrap(),
        store::RefreshOutcome::NotComposio
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn only_composio_links_cap_their_backfill_at_thirty_days(db: PgPool) {
    let actor = connect_actor("owner@example.com");
    insert_user(&db, &actor).await;
    let profile = GmailProfile {
        email: "owner@example.com".into(),
        history_id: "1".into(),
    };
    let connected = connect_gmail(
        &db,
        &actor,
        &connection(&actor, "ca_1", Toolkit::Gmail),
        "cu_1",
        &profile,
    )
    .await
    .unwrap();
    let job_created_at = chrono::Utc::now();

    let floor = super::backfill_received_after(&db, connected.link.id, job_created_at)
        .await
        .unwrap();
    let other = super::backfill_received_after(&db, Uuid::now_v7(), job_created_at)
        .await
        .unwrap();

    assert_eq!(floor, Some(job_created_at - chrono::Duration::days(30)));
    assert_eq!(other, None);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_calendar_from_another_google_account_is_refused(db: PgPool) {
    let actor = connect_actor("owner@example.com");
    insert_user(&db, &actor).await;
    let gmail = connect_gmail(
        &db,
        &actor,
        &connection(&actor, "ca_mail", Toolkit::Gmail),
        "cu_1",
        &GmailProfile {
            email: "owner@example.com".into(),
            history_id: "1".into(),
        },
    )
    .await
    .unwrap();
    let calendar = connection(&actor, "ca_calendar", Toolkit::Googlecalendar);

    let other = connect::attach_google_calendar(
        &db,
        &actor,
        gmail.link.id,
        &calendar,
        "cu_1",
        "someone-else@example.com",
    )
    .await;
    assert!(matches!(other, Err(ConnectError::Conflict(_))));
    let accounts = store::accounts_for_link(&db, gmail.link.id).await.unwrap();
    assert_eq!(accounts.len(), 1);

    let replaced = connect::attach_google_calendar(
        &db,
        &actor,
        gmail.link.id,
        &calendar,
        "cu_1",
        "Owner@Example.com",
    )
    .await
    .unwrap();
    assert_eq!(replaced, None);
    let accounts = store::accounts_for_link(&db, gmail.link.id).await.unwrap();
    assert_eq!(accounts.len(), 2);
}

/// Turn a Composio link back into a native one for the takeover tests: no
/// Composio rows or sync policy.
#[expect(clippy::disallowed_methods, reason = "test fixture writes")]
async fn make_native(db: &PgPool, link: Uuid) {
    for statement in [
        "DELETE FROM email_link_composio_accounts WHERE link_id = $1",
        "DELETE FROM email_link_sync_policy WHERE link_id = $1",
    ] {
        sqlx::query(statement).bind(link).execute(db).await.unwrap();
    }
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
#[expect(clippy::disallowed_methods, reason = "test fixture reads and writes")]
async fn an_outlook_takeover_retires_the_native_microsoft_grant(db: PgPool) {
    let actor = connect_actor("owner@example.com");
    insert_user(&db, &actor).await;
    let identity = OutlookIdentity {
        email: "owner@example.com".into(),
        mailbox_id: "graph-user".into(),
    };
    let first = connect_outlook(
        &db,
        &actor,
        &connection(&actor, "ca_o", Toolkit::Outlook),
        "cu_1",
        &identity,
    )
    .await
    .unwrap();
    let link = first.link.id;
    make_native(&db, link).await;
    let grant = Uuid::now_v7();
    sqlx::query("UPDATE email_links SET grant_id = $2 WHERE id = $1")
        .bind(link)
        .bind(grant)
        .execute(&db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO email_mailbox_custodians (link_id, actor_id, fusionauth_user_id, grant_id, grant_generation, granted_scopes)
        VALUES ($1, $2, $3, $4, 1, '{}')",
    )
    .bind(link)
    .bind(actor.macro_id.as_ref())
    .bind(&actor.fusion_user_id)
    .bind(grant)
    .execute(&db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO email_provider_subscriptions (link_id, generation, provider_id, client_state_hash, expires_at)
        VALUES ($1, 1, 'sub-1', '\\x00', now() + interval '1 day')",
    )
    .bind(link)
    .execute(&db)
    .await
    .unwrap();

    let taken = connect_outlook(
        &db,
        &actor,
        &connection(&actor, "ca_o2", Toolkit::Outlook),
        "cu_1",
        &identity,
    )
    .await
    .unwrap();

    assert_eq!(taken.link.id, link);
    let (grant_id, generation): (Option<Uuid>, i64) =
        sqlx::query_as("SELECT grant_id, grant_generation FROM email_links WHERE id = $1")
            .bind(link)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(grant_id, None);
    assert_eq!(generation, 2);
    let (custodians, subscriptions, revocations): (i64, i64, i64) = sqlx::query_as(
        "SELECT
            (SELECT count(*) FROM email_mailbox_custodians WHERE link_id = $1),
            (SELECT count(*) FROM email_provider_subscriptions WHERE link_id = $1),
            (SELECT count(*) FROM email_mailbox_lifecycle_outbox WHERE link_id = $1
                AND payload->>'kind' = 'revoke_microsoft_grant' AND payload->>'grant_id' = $2::text)",
    )
    .bind(link)
    .bind(grant)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!((custodians, subscriptions, revocations), (0, 0, 1));
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn only_a_native_gmail_link_is_torn_down_before_a_takeover(db: PgPool) {
    let actor = connect_actor("owner@example.com");
    insert_user(&db, &actor).await;
    let gmail = connect_gmail(
        &db,
        &actor,
        &connection(&actor, "ca_mail", Toolkit::Gmail),
        "cu_1",
        &GmailProfile {
            email: "owner@example.com".into(),
            history_id: "1".into(),
        },
    )
    .await
    .unwrap();
    assert!(
        connect::native_gmail_link(&db, &actor, "owner@example.com")
            .await
            .unwrap()
            .is_none(),
        "a Composio link has no native grant to tear down"
    );
    make_native(&db, gmail.link.id).await;
    let native = connect::native_gmail_link(&db, &actor, "Owner@Example.com")
        .await
        .unwrap()
        .expect("the native link");
    assert_eq!(native.id, gmail.link.id);
    let stranger = connect_actor("stranger@example.com");
    assert!(
        connect::native_gmail_link(&db, &stranger, "owner@example.com")
            .await
            .unwrap()
            .is_none()
    );
}
