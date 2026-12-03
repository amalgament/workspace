use std::sync::Mutex;

use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::cowlike::CowLike;
use sqlx::PgPool;

use super::*;
use crate::domain::models::{
    ConnectStart, ConnectionPurpose, MacroUserIdStr, PipedreamAccount, PipedreamConnection,
};
use crate::domain::ports::{ConnectionStore, StartConnectionError};
use crate::outbound::pg_connection_repo::PgConnectionRepo;

const OWNER: &str = "macro|owner@example.com";

/// A provider whose account deletions fail `failures` times, then succeed.
struct Flaky {
    failures: Mutex<u32>,
    calls: Mutex<Vec<String>>,
}

impl Flaky {
    fn failing(failures: u32) -> Self {
        Self {
            failures: Mutex::new(failures),
            calls: Mutex::new(Vec::new()),
        }
    }
}

impl PipedreamConnect for Flaky {
    fn external_user_id(&self, user: &MacroUserIdStr<'static>) -> String {
        user.to_string()
    }

    async fn start_connection(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<ConnectStart, StartConnectionError> {
        unreachable!("disconnecting never connects")
    }

    async fn get_account(&self, _: &str) -> anyhow::Result<Option<PipedreamAccount>> {
        unreachable!("disconnecting never reads an account")
    }

    async fn list_accounts(&self, _: &str, _: &str) -> anyhow::Result<Vec<PipedreamAccount>> {
        unreachable!("disconnecting never lists accounts")
    }

    async fn delete_account(&self, account_id: &str) -> anyhow::Result<()> {
        self.calls.lock().unwrap().push(account_id.to_owned());
        let mut failures = self.failures.lock().unwrap();
        if *failures > 0 {
            *failures -= 1;
            anyhow::bail!("provider unavailable");
        }
        Ok(())
    }
}

async fn one_time(store: &PgConnectionRepo, account: &str) -> OneTimeConnection {
    let owner = MacroUserIdStr::parse_from_str(OWNER).unwrap().into_owned();
    store
        .save(&PipedreamConnection {
            user_id: owner.clone(),
            app_slug: "hubspot".into(),
            server_name: "HubSpot".into(),
            account_id: account.into(),
            enabled: true,
            provider: crate::domain::models::ConnectionProvider::Pipedream,
        })
        .await
        .unwrap();
    store
        .set_purpose(&owner, "hubspot", ConnectionPurpose::OneTimeImport)
        .await
        .unwrap();
    store.one_time_connections(10).await.unwrap()[0].clone()
}

/// A provider deletion that fails stays queued and is retried until the
/// provider confirms; the person's list says it is disconnected meanwhile.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("users"))
)]
async fn a_failed_provider_deletion_is_retried_until_it_succeeds(pool: PgPool) {
    let store = PgConnectionRepo::new(pool);
    let provider = Flaky::failing(1);
    let connection = one_time(&store, "ca_1").await;

    assert!(
        disconnect_one_time(&store, &provider, &connection)
            .await
            .unwrap()
    );
    let pending = store.pending_provider_deletes(10).await.unwrap();
    assert_eq!(pending.len(), 1, "the failed deletion is queued");
    assert_eq!(
        (pending[0].account_id.as_str(), pending[0].attempts),
        ("ca_1", 1)
    );

    assert_eq!(retry_provider_deletes(&store, &provider).await.unwrap(), 1);
    assert!(store.pending_provider_deletes(10).await.unwrap().is_empty());
    assert_eq!(*provider.calls.lock().unwrap(), vec!["ca_1", "ca_1"]);
    // Nothing left to retry, so the provider is not called again.
    assert_eq!(retry_provider_deletes(&store, &provider).await.unwrap(), 0);
    assert_eq!(provider.calls.lock().unwrap().len(), 2);
}

/// A deletion that keeps failing is reported once, after
/// `ALERT_AFTER_ATTEMPTS` tries, and still retried after that.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("users"))
)]
async fn a_deletion_that_keeps_failing_is_reported_once_and_still_retried(pool: PgPool) {
    let store = PgConnectionRepo::new(pool);
    let provider = Flaky::failing(u32::MAX);
    let connection = one_time(&store, "ca_2").await;
    assert!(
        disconnect_one_time(&store, &provider, &connection)
            .await
            .unwrap()
    );
    for _ in 1..ALERT_AFTER_ATTEMPTS {
        retry_provider_deletes(&store, &provider).await.unwrap();
    }
    let pending = store.pending_provider_deletes(10).await.unwrap();
    assert_eq!(pending[0].attempts, ALERT_AFTER_ATTEMPTS);
    // The alert was taken at the fifth failure; it is not sent again.
    assert!(
        !store
            .mark_provider_delete_alerted(&pending[0])
            .await
            .unwrap()
    );
    retry_provider_deletes(&store, &provider).await.unwrap();
    assert_eq!(
        store.pending_provider_deletes(10).await.unwrap()[0].attempts,
        ALERT_AFTER_ATTEMPTS + 1,
        "still retried"
    );
}

/// A connection changed since it was listed is not disconnected, and its
/// provider account is never touched.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("users"))
)]
async fn a_changed_connection_keeps_its_provider_account(pool: PgPool) {
    let store = PgConnectionRepo::new(pool);
    let provider = Flaky::failing(0);
    let listed = one_time(&store, "ca_3").await;
    let owner = MacroUserIdStr::parse_from_str(OWNER).unwrap().into_owned();
    store
        .set_purpose(&owner, "hubspot", ConnectionPurpose::Keep)
        .await
        .unwrap();
    assert!(
        !disconnect_one_time(&store, &provider, &listed)
            .await
            .unwrap()
    );
    assert!(provider.calls.lock().unwrap().is_empty());
    assert!(store.pending_provider_deletes(10).await.unwrap().is_empty());
}
