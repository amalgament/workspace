use crate::domain::models::{
    ConnectionProvider, ConnectorOverlay, MacroUserIdStr, PipedreamConnection,
};
use crate::domain::ports::{
    AppConnections, ConnectionStore, ConnectorOverlays, MailAccounts, ProviderAccounts,
};
use macro_user_id::cowlike::CowLike;
use sqlx::PgPool;

/// Postgres-backed [`ConnectionStore`] over the `pipedream_mcp_connections` table,
/// and [`ConnectorOverlays`] over `mcp_overlays`.
///
/// Rows hold no secrets: Pipedream owns the OAuth grants, we persist only
/// the app, its display name, and the Pipedream account ID.
#[derive(Clone)]
pub struct PgConnectionRepo {
    pool: PgPool,
}

impl PgConnectionRepo {
    /// Create a repository over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl MailAccounts for PgConnectionRepo {
    #[tracing::instrument(skip(self), err)]
    #[expect(
        clippy::disallowed_methods,
        reason = "runtime query: the statement is not in the offline cache yet"
    )]
    async fn is_mail_account(&self, account_id: &str) -> anyhow::Result<bool> {
        Ok(sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM email_link_composio_accounts WHERE connected_account_id = $1)",
        )
        .bind(account_id)
        .fetch_one(&self.pool)
        .await?)
    }
}

impl ConnectionStore for PgConnectionRepo {
    type Err = anyhow::Error;

    #[tracing::instrument(skip(self), err)]
    async fn save(&self, record: &PipedreamConnection) -> Result<(), Self::Err> {
        upsert_connection(&self.pool, record).await
    }

    #[tracing::instrument(skip(self), err)]
    async fn load(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> Result<Option<PipedreamConnection>, Self::Err> {
        let row = sqlx::query!(
            r#"
            SELECT user_id, app_slug, server_name, account_id, enabled, provider
            FROM pipedream_mcp_connections
            WHERE user_id = $1 AND app_slug = $2
                AND (provider = 'connect'
                    OR NOT EXISTS (SELECT 1 FROM mcp_overlays o WHERE o.app_slug = $2))
            "#,
            user_id.as_ref(),
            app_slug,
        )
        .fetch_optional(&self.pool)
        .await?;

        row.map(|row| {
            to_record(
                row.user_id,
                row.app_slug,
                row.server_name,
                row.account_id,
                row.enabled,
                row.provider,
            )
        })
        .transpose()
    }

    #[tracing::instrument(skip(self), err)]
    async fn delete(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> Result<(), Self::Err> {
        sqlx::query!(
            "DELETE FROM pipedream_mcp_connections WHERE user_id = $1 AND app_slug = $2",
            user_id.as_ref(),
            app_slug,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    #[tracing::instrument(skip(self), err)]
    async fn list(
        &self,
        user_id: &MacroUserIdStr<'static>,
    ) -> Result<Vec<PipedreamConnection>, Self::Err> {
        let rows = sqlx::query!(
            r#"
            SELECT user_id, app_slug, server_name, account_id, enabled, provider
            FROM pipedream_mcp_connections c
            WHERE user_id = $1
                AND (c.provider = 'connect'
                    OR NOT EXISTS (SELECT 1 FROM mcp_overlays o WHERE o.app_slug = c.app_slug))
            ORDER BY server_name
            "#,
            user_id.as_ref(),
        )
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter()
            .map(|row| {
                to_record(
                    row.user_id,
                    row.app_slug,
                    row.server_name,
                    row.account_id,
                    row.enabled,
                    row.provider,
                )
            })
            .collect()
    }
}

impl AppConnections for PgConnectionRepo {
    #[tracing::instrument(skip(self), err)]
    async fn list_enabled_for_app(
        &self,
        app_slug: &str,
    ) -> anyhow::Result<Vec<PipedreamConnection>> {
        let rows = sqlx::query!(
            r#"
            SELECT user_id, app_slug, server_name, account_id, enabled, provider
            FROM pipedream_mcp_connections
            WHERE app_slug = $1 AND enabled
                AND (provider = 'connect'
                    OR NOT EXISTS (SELECT 1 FROM mcp_overlays o WHERE o.app_slug = $1))
            "#,
            app_slug,
        )
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter()
            .map(|row| {
                to_record(
                    row.user_id,
                    row.app_slug,
                    row.server_name,
                    row.account_id,
                    row.enabled,
                    row.provider,
                )
            })
            .collect()
    }
}

impl ConnectorOverlays for PgConnectionRepo {
    #[tracing::instrument(skip(self), err)]
    async fn overlays(&self) -> anyhow::Result<Vec<ConnectorOverlay>> {
        Ok(sqlx::query_as!(
            ConnectorOverlay,
            "SELECT app_slug, server_url FROM mcp_overlays ORDER BY app_slug"
        )
        .fetch_all(&self.pool)
        .await?)
    }

    #[tracing::instrument(skip(self), err)]
    async fn overlay(&self, app_slug: &str) -> anyhow::Result<Option<ConnectorOverlay>> {
        Ok(sqlx::query_as!(
            ConnectorOverlay,
            "SELECT app_slug, server_url FROM mcp_overlays WHERE app_slug = $1",
            app_slug,
        )
        .fetch_optional(&self.pool)
        .await?)
    }
}

impl ProviderAccounts for PgConnectionRepo {
    #[tracing::instrument(skip(self), err)]
    #[expect(
        clippy::disallowed_methods,
        reason = "runtime query: the statement is not in the offline cache yet"
    )]
    async fn provider_account(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
        account_id: &str,
    ) -> anyhow::Result<Option<String>> {
        Ok(sqlx::query_scalar::<_, String>(
            "SELECT provider_account FROM connected_app_provider_accounts
             WHERE user_id = $1 AND app_slug = $2 AND account_id = $3",
        )
        .bind(user_id.as_ref())
        .bind(app_slug)
        .bind(account_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    #[tracing::instrument(skip(self), err)]
    #[expect(
        clippy::disallowed_methods,
        reason = "runtime query: the statement is not in the offline cache yet"
    )]
    async fn save_with_provider_account(
        &self,
        record: &PipedreamConnection,
        provider_account: Option<&str>,
    ) -> anyhow::Result<()> {
        let mut transaction = self.pool.begin().await?;
        upsert_connection(&mut *transaction, record).await?;
        match provider_account {
            Some(provider_account) => {
                sqlx::query(
                    "INSERT INTO connected_app_provider_accounts
                        (user_id, app_slug, account_id, provider_account)
                     VALUES ($1, $2, $3, $4)
                     ON CONFLICT (user_id, app_slug) DO UPDATE SET
                        account_id = EXCLUDED.account_id,
                        provider_account = EXCLUDED.provider_account,
                        updated_at = NOW()",
                )
                .bind(record.user_id.as_ref())
                .bind(&record.app_slug)
                .bind(&record.account_id)
                .bind(provider_account)
                .execute(&mut *transaction)
                .await?;
            }
            None => {
                sqlx::query(
                    "DELETE FROM connected_app_provider_accounts
                     WHERE user_id = $1 AND app_slug = $2",
                )
                .bind(record.user_id.as_ref())
                .bind(&record.app_slug)
                .execute(&mut *transaction)
                .await?;
            }
        }
        transaction.commit().await?;
        Ok(())
    }
}

/// Insert or replace `record` through `executor`, a pool or a transaction.
async fn upsert_connection(
    executor: impl sqlx::PgExecutor<'_>,
    record: &PipedreamConnection,
) -> anyhow::Result<()> {
    sqlx::query!(
        // Indented as the statement was in `save`: the offline query cache
        // is keyed by its exact text.
        r#"
            INSERT INTO pipedream_mcp_connections (user_id, app_slug, server_name, account_id, enabled, provider)
            VALUES ($1, $2, $3, $4, $5, $6)
            ON CONFLICT (user_id, app_slug) DO UPDATE SET
                server_name = EXCLUDED.server_name,
                account_id = EXCLUDED.account_id,
                enabled = EXCLUDED.enabled,
                provider = EXCLUDED.provider,
                updated_at = NOW()
            "#,
        record.user_id.as_ref(),
        record.app_slug,
        record.server_name,
        record.account_id,
        record.enabled,
        record.provider.as_str(),
    )
    .execute(executor)
    .await?;
    Ok(())
}

fn to_record(
    user_id: String,
    app_slug: String,
    server_name: String,
    account_id: String,
    enabled: bool,
    provider: String,
) -> anyhow::Result<PipedreamConnection> {
    let user_id = MacroUserIdStr::parse_from_str(&user_id)?.into_owned();
    Ok(PipedreamConnection {
        user_id,
        app_slug,
        server_name,
        account_id,
        enabled,
        provider: ConnectionProvider::parse(&provider)?,
    })
}

mod intents;
mod sharing;

#[cfg(test)]
mod test;
