use super::*;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use pipedream_mcp::domain::models::{ConnectStart, MacroUserIdStr, PipedreamAccount};
use pipedream_mcp::domain::ports::StartConnectionError;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Composio whose deletes fail while `failing` is set, recording each try.
#[derive(Default)]
struct Deletes {
    failing: AtomicBool,
    tried: Mutex<Vec<String>>,
}

impl PipedreamConnect for Deletes {
    fn external_user_id(&self, user: &MacroUserIdStr<'static>) -> String {
        user.to_string()
    }
    async fn start_connection(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<ConnectStart, StartConnectionError> {
        Err(StartConnectionError::AppRequired)
    }
    async fn get_account(&self, _: &str) -> anyhow::Result<Option<PipedreamAccount>> {
        Ok(None)
    }
    async fn list_accounts(&self, _: &str, _: &str) -> anyhow::Result<Vec<PipedreamAccount>> {
        Ok(Vec::new())
    }
    async fn delete_account(&self, account_id: &str) -> anyhow::Result<()> {
        self.tried.lock().unwrap().push(account_id.to_owned());
        if self.failing.load(Ordering::SeqCst) {
            anyhow::bail!("Composio is down");
        }
        Ok(())
    }
}

#[expect(clippy::disallowed_methods, reason = "reading back the queue")]
async fn queued(db: &PgPool) -> Vec<(String, i32)> {
    sqlx::query_as(
        "SELECT connected_account_id, attempts FROM composio_account_deletions ORDER BY 1",
    )
    .fetch_all(db)
    .await
    .unwrap()
}

#[expect(clippy::disallowed_methods, reason = "making a queued row due")]
async fn make_due(db: &PgPool) {
    sqlx::query("UPDATE composio_account_deletions SET next_attempt_at = now()")
        .execute(db)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_failed_delete_is_retried_until_composio_confirms(db: PgPool) {
    let composio = Deletes::default();
    composio.failing.store(true, Ordering::SeqCst);

    delete_accounts(&composio, &db, &["ca_1".to_owned()]).await;
    assert_eq!(queued(&db).await, [("ca_1".to_owned(), 0)]);

    // A retry that fails again keeps the row and pushes it out.
    assert_eq!(retry_due(&composio, &db).await.unwrap(), 0);
    assert_eq!(queued(&db).await, [("ca_1".to_owned(), 1)]);
    // Not due yet: nothing is tried.
    assert_eq!(retry_due(&composio, &db).await.unwrap(), 0);
    assert_eq!(composio.tried.lock().unwrap().len(), 2);

    composio.failing.store(false, Ordering::SeqCst);
    make_due(&db).await;
    assert_eq!(retry_due(&composio, &db).await.unwrap(), 1);
    assert!(queued(&db).await.is_empty());
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_confirmed_delete_queues_nothing(db: PgPool) {
    let composio = Deletes::default();
    delete_accounts(&composio, &db, &["ca_1".to_owned(), "ca_2".to_owned()]).await;
    assert!(queued(&db).await.is_empty());
}
