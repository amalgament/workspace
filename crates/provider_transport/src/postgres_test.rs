//! Postgres adapters against a migrated MacroDB, including the connect
//! flow's `email_link_composio_accounts`.

use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    ComposioCredentialError, ComposioToolkit, Credential, PgComposioLinkAccounts, PgUsageRecorder,
    ProxyPurpose, ProxyUsage, composio_credential,
};

#[expect(clippy::disallowed_methods, reason = "test fixture rows")]
async fn insert_account(pool: &PgPool, link_id: Uuid, toolkit: &str, id: &str, status: &str) {
    sqlx::query(
        "INSERT INTO email_links (id, macro_id, fusionauth_user_id, email_address, provider)
         VALUES ($1, 'macro|owner@example.com', $2, $3, 'GMAIL')",
    )
    .bind(link_id)
    .bind(Uuid::now_v7().to_string())
    .bind(format!("{id}@example.com"))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO email_link_composio_accounts
            (link_id, toolkit, connected_account_id, composio_user_id, status)
         VALUES ($1, $2, $3, 'macro-user', $4)",
    )
    .bind(link_id)
    .bind(toolkit)
    .bind(id)
    .bind(status)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn composio_links_resolve_by_toolkit_and_status(pool: PgPool) {
    let active = Uuid::now_v7();
    let inactive = Uuid::now_v7();
    insert_account(&pool, active, "gmail", "ca_active", "active").await;
    insert_account(&pool, inactive, "outlook", "ca_inactive", "needs_reauth").await;
    let accounts = PgComposioLinkAccounts::new(pool);

    let credential = composio_credential(&accounts, active, ComposioToolkit::Gmail)
        .await
        .unwrap();
    let other_toolkit = composio_credential(&accounts, active, ComposioToolkit::GoogleCalendar)
        .await
        .unwrap();
    let stale = composio_credential(&accounts, inactive, ComposioToolkit::Outlook).await;

    let Some(Credential::Composio(account)) = credential else {
        panic!("expected a Composio credential, got {credential:?}");
    };
    assert_eq!(account.connected_account_id, "ca_active");
    assert_eq!(account.link_id, Some(active));
    assert_eq!(other_toolkit, None);
    assert!(matches!(stale, Err(ComposioCredentialError::Inactive)));
}

#[expect(clippy::disallowed_methods, reason = "reading back the counted rows")]
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn usage_upserts_one_row_per_day_link_toolkit_and_purpose(pool: PgPool) {
    let recorder = PgUsageRecorder::new(pool.clone());
    let unlinked = ProxyUsage {
        link_id: None,
        toolkit: "gmail".into(),
        purpose: ProxyPurpose::Metadata,
        failed: false,
    };
    let linked_failure = ProxyUsage {
        link_id: Some(Uuid::now_v7()),
        failed: true,
        ..unlinked.clone()
    };

    recorder.add(&unlinked).await.unwrap();
    recorder.add(&unlinked).await.unwrap();
    recorder.add(&linked_failure).await.unwrap();

    let rows: Vec<(Option<Uuid>, i64, i64)> = sqlx::query_as(
        "SELECT link_id, calls, errors FROM composio_proxy_usage_daily ORDER BY link_id NULLS FIRST",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows, [(None, 2, 0), (linked_failure.link_id, 1, 1)]);
}
