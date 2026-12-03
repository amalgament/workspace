//! [`ReadCheckpoints`] over `import_crm_read` (which read owns a user's
//! pages for an app and account) and `import_crm_read_page`.

use async_trait::async_trait;
/// The port this implements, for hosts that hold it as a trait object.
pub use import_crm::checkpoint::ReadCheckpoints;
use import_crm::checkpoint::{CheckpointPage, ReadId, StartedRead};
use macro_user_id::user_id::MacroUserIdStr;
use sqlx::PgPool;
use uuid::Uuid;

#[cfg(test)]
mod test;

/// How long kept pages stay usable. A read resumed later would mix records
/// read a day apart, so it starts over; the sweep deletes anything older.
const EXPIRY: &str = "24 hours";

/// Postgres-backed CRM read checkpoints.
#[derive(Debug, Clone)]
pub struct PgCrmReadCheckpoints {
    pool: PgPool,
}

impl PgCrmReadCheckpoints {
    /// Keep pages in `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

type PageRow = (
    String,
    Option<String>,
    sqlx::types::Json<Vec<serde_json::Value>>,
);

#[async_trait]
impl ReadCheckpoints for PgCrmReadCheckpoints {
    #[tracing::instrument(skip(self, user), err)]
    #[expect(
        clippy::disallowed_methods,
        reason = "runtime query: the tables' migration is not in the offline cache yet"
    )]
    async fn start(
        &self,
        user: &MacroUserIdStr<'static>,
        app: &str,
        account: &str,
    ) -> anyhow::Result<StartedRead> {
        let id = Uuid::now_v7();
        let mut transaction = self.pool.begin().await?;
        // Taking the key over fences any earlier read of it.
        sqlx::query(
            "INSERT INTO import_crm_read (read_id, user_id, app_slug, account)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (user_id, app_slug, account)
             DO UPDATE SET read_id = EXCLUDED.read_id, started_at = NOW()",
        )
        .bind(id)
        .bind(user.as_ref())
        .bind(app)
        .bind(account)
        .execute(&mut *transaction)
        .await?;
        // Any expired page makes the whole read stale.
        sqlx::query(&format!(
            "DELETE FROM import_crm_read_page
             WHERE user_id = $1 AND app_slug = $2 AND account = $3
               AND EXISTS (
                 SELECT 1 FROM import_crm_read_page old
                 WHERE old.user_id = $1 AND old.app_slug = $2 AND old.account = $3
                   AND old.created_at < NOW() - interval '{EXPIRY}')"
        ))
        .bind(user.as_ref())
        .bind(app)
        .bind(account)
        .execute(&mut *transaction)
        .await?;
        let rows: Vec<PageRow> = sqlx::query_as(
            "SELECT listing, next, items FROM import_crm_read_page
             WHERE user_id = $1 AND app_slug = $2 AND account = $3
             ORDER BY seq",
        )
        .bind(user.as_ref())
        .bind(app)
        .bind(account)
        .fetch_all(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(StartedRead {
            id: ReadId(id),
            pages: rows
                .into_iter()
                .map(|(listing, next, items)| CheckpointPage {
                    listing,
                    next,
                    items: items.0,
                })
                .collect(),
        })
    }

    #[tracing::instrument(skip(self, page), fields(listing = %page.listing, items = page.items.len()), err)]
    #[expect(
        clippy::disallowed_methods,
        reason = "runtime query: the tables' migration is not in the offline cache yet"
    )]
    async fn add(&self, read: ReadId, page: &CheckpointPage) -> anyhow::Result<bool> {
        let added = sqlx::query(
            "INSERT INTO import_crm_read_page (user_id, app_slug, account, listing, next, items)
             SELECT user_id, app_slug, account, $2, $3, $4
             FROM import_crm_read WHERE read_id = $1
             FOR SHARE",
        )
        .bind(read.0)
        .bind(&page.listing)
        .bind(&page.next)
        .bind(sqlx::types::Json(&page.items))
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(added > 0)
    }

    #[tracing::instrument(skip(self), err)]
    #[expect(
        clippy::disallowed_methods,
        reason = "runtime query: the tables' migration is not in the offline cache yet"
    )]
    async fn finish(&self, read: ReadId) -> anyhow::Result<()> {
        sqlx::query(
            "WITH finished AS (
                 DELETE FROM import_crm_read WHERE read_id = $1
                 RETURNING user_id, app_slug, account
             )
             DELETE FROM import_crm_read_page page USING finished
             WHERE page.user_id = finished.user_id
               AND page.app_slug = finished.app_slug
               AND page.account = finished.account",
        )
        .bind(read.0)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    #[tracing::instrument(skip(self, user), err)]
    #[expect(
        clippy::disallowed_methods,
        reason = "runtime query: the tables' migration is not in the offline cache yet"
    )]
    async fn forget_app(&self, user: &MacroUserIdStr<'static>, app: &str) -> anyhow::Result<()> {
        let mut transaction = self.pool.begin().await?;
        for table in ["import_crm_read_page", "import_crm_read"] {
            sqlx::query(&format!(
                "DELETE FROM {table} WHERE user_id = $1 AND app_slug = $2"
            ))
            .bind(user.as_ref())
            .bind(app)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    #[tracing::instrument(skip(self), err)]
    #[expect(
        clippy::disallowed_methods,
        reason = "runtime query: the tables' migration is not in the offline cache yet"
    )]
    async fn sweep_expired(&self) -> anyhow::Result<u64> {
        let pages = sqlx::query(&format!(
            "DELETE FROM import_crm_read_page WHERE created_at < NOW() - interval '{EXPIRY}'"
        ))
        .execute(&self.pool)
        .await?
        .rows_affected();
        sqlx::query(&format!(
            "DELETE FROM import_crm_read WHERE started_at < NOW() - interval '{EXPIRY}'"
        ))
        .execute(&self.pool)
        .await?;
        Ok(pages)
    }
}
