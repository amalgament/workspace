//! Webhooks in Postgres, `database_webhooks`.

#[cfg(test)]
mod test;

use chrono::{DateTime, Utc};
use models_databases::{DatabaseId, TableId};
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::models::{DatabaseWebhook, NewWebhook, WebhookId};
use crate::domain::ports::{DatabaseWebhooksRepo, KeyLock};

/// [`DatabaseWebhooksRepo`] over MacroDB.
#[derive(Debug, Clone)]
pub struct PgWebhooksRepo {
    pool: PgPool,
    /// Key locks wait and hold here, never in `pool`: an upsert holds its
    /// lock while it writes through `pool`, so lock holders and waiters
    /// can never use up the connections the writes need.
    locks: PgPool,
}

impl PgWebhooksRepo {
    /// Webhooks kept in `pool`.
    pub fn new(pool: PgPool) -> Self {
        let locks = sqlx::postgres::PgPoolOptions::new()
            .max_connections(KEY_LOCK_CONNECTIONS)
            .connect_lazy_with((*pool.connect_options()).clone());
        Self { pool, locks }
    }
}

/// Connections the key locks of one repository may hold at once; more
/// deliveries at once wait for one.
const KEY_LOCK_CONNECTIONS: u32 = 4;

/// A delivery's key locks, held by an open transaction's advisory locks:
/// committing or rolling back the transaction ends them.
pub struct PgKeyLock {
    transaction: Option<sqlx::Transaction<'static, sqlx::Postgres>>,
}

impl KeyLock for PgKeyLock {
    async fn release(mut self) {
        if let Some(transaction) = self.transaction.take()
            && let Err(error) = transaction.commit().await
        {
            tracing::warn!(error = ?error, "could not end a key lock's transaction");
        }
    }
}

impl Drop for PgKeyLock {
    fn drop(&mut self) {
        // Dropped unreleased (the caller went away mid-delivery): end the
        // transaction now so the locks do not wait in the pool.
        if let Some(transaction) = self.transaction.take()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            handle.spawn(async move {
                if let Err(error) = transaction.rollback().await {
                    tracing::warn!(error = ?error, "could not end a dropped key lock's transaction");
                }
            });
        }
    }
}

struct WebhookRow {
    id: Uuid,
    database_id: Uuid,
    table_id: Uuid,
    created_by: String,
    token_prefix: String,
    created_at: DateTime<Utc>,
}

impl From<WebhookRow> for DatabaseWebhook {
    fn from(row: WebhookRow) -> Self {
        Self {
            id: row.id,
            database_id: DatabaseId::from_uuid(row.database_id),
            table_id: TableId::from_uuid(row.table_id),
            created_by: row.created_by,
            token_prefix: row.token_prefix,
            created_at: row.created_at,
        }
    }
}

impl DatabaseWebhooksRepo for PgWebhooksRepo {
    type KeyLock = PgKeyLock;

    #[tracing::instrument(skip_all, fields(keys = keys.len()), err)]
    async fn lock_keys(
        &self,
        table: TableId,
        keys: &[String],
    ) -> Result<PgKeyLock, rootcause::Report> {
        let mut transaction = self
            .locks
            .begin()
            .await
            .map_err(|error| rootcause::Report::new(error).into_dynamic())?;
        // In the order given (sorted by the caller), so two deliveries never
        // wait on each other's half.
        for key in keys {
            let name = format!("row-upsert:{table}:{key}");
            sqlx::query!(
                "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
                name
            )
            .execute(&mut *transaction)
            .await
            .map_err(|error| rootcause::Report::new(error).into_dynamic())?;
        }
        Ok(PgKeyLock {
            transaction: Some(transaction),
        })
    }

    #[tracing::instrument(skip_all, err)]
    async fn insert_webhook(
        &self,
        webhook: NewWebhook,
    ) -> Result<DatabaseWebhook, rootcause::Report> {
        let row = sqlx::query_as!(
            WebhookRow,
            r#"
            INSERT INTO database_webhooks
                (id, database_id, table_id, created_by, token_hash, token_prefix)
            VALUES ($1, $2, $3, $4, $5, $6)
            RETURNING id, database_id, table_id, created_by, token_prefix, created_at
            "#,
            webhook.id,
            webhook.database_id.as_uuid(),
            webhook.table_id.as_uuid(),
            webhook.created_by,
            &webhook.token_hash[..],
            webhook.token_prefix,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(row.into())
    }

    #[tracing::instrument(skip(self), err)]
    async fn database_webhooks(
        &self,
        database_id: DatabaseId,
    ) -> Result<Vec<DatabaseWebhook>, rootcause::Report> {
        let rows = sqlx::query_as!(
            WebhookRow,
            r#"
            SELECT id, database_id, table_id, created_by, token_prefix, created_at
            FROM database_webhooks
            WHERE database_id = $1
            ORDER BY created_at, id
            "#,
            database_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    #[tracing::instrument(skip(self), err)]
    async fn delete_webhook(
        &self,
        database_id: DatabaseId,
        webhook_id: WebhookId,
    ) -> Result<bool, rootcause::Report> {
        let deleted = sqlx::query!(
            "DELETE FROM database_webhooks WHERE id = $1 AND database_id = $2",
            webhook_id,
            database_id.as_uuid(),
        )
        .execute(&self.pool)
        .await?;
        Ok(deleted.rows_affected() > 0)
    }

    #[tracing::instrument(skip_all, err)]
    async fn take_rows(
        &self,
        database: DatabaseId,
        day: chrono::NaiveDate,
        rows: i64,
        cap: i64,
    ) -> Result<bool, rootcause::Report> {
        // One statement: add to today's count only while it stays within the
        // cap. No row back means the cap refused it.
        let counted = sqlx::query_scalar!(
            r#"
            INSERT INTO database_webhook_rows_daily AS d (database_id, day, rows)
            SELECT $1, $2, $3::BIGINT WHERE $3::BIGINT <= $4::BIGINT
            ON CONFLICT (database_id, day) DO UPDATE
                SET rows = d.rows + EXCLUDED.rows
                WHERE d.rows + EXCLUDED.rows <= $4::BIGINT
            RETURNING rows
            "#,
            database.as_uuid(),
            day,
            rows,
            cap,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(counted.is_some())
    }

    async fn return_rows(
        &self,
        database: DatabaseId,
        day: chrono::NaiveDate,
        rows: i64,
    ) -> Result<(), rootcause::Report> {
        sqlx::query!(
            "UPDATE database_webhook_rows_daily SET rows = GREATEST(rows - $3, 0)
             WHERE database_id = $1 AND day = $2",
            database.as_uuid(),
            day,
            rows,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn webhook_by_token_hash(
        &self,
        token_hash: [u8; 32],
    ) -> Result<Option<DatabaseWebhook>, rootcause::Report> {
        let row = sqlx::query_as!(
            WebhookRow,
            r#"
            SELECT id, database_id, table_id, created_by, token_prefix, created_at
            FROM database_webhooks
            WHERE token_hash = $1
            "#,
            &token_hash[..],
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(Into::into))
    }
}
