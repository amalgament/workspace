//! [`ConnectionIntents`] over `connection_intents`, and each connection's
//! purpose on `pipedream_mcp_connections`.

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use macro_user_id::cowlike::CowLike;
use uuid::Uuid;

use super::PgConnectionRepo;

#[cfg(test)]
mod test;
use crate::domain::models::{
    ConnectionIntent, ConnectionPurpose, DisconnectedAfterImport, IntentKind, MacroUserIdStr,
    OneTimeConnection, PendingProviderDelete,
};
use crate::domain::ports::{ConnectionIntents, IntentError};

struct IntentRow {
    id: Uuid,
    user_id: String,
    app_slug: String,
    kind: String,
    purpose: Option<String>,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    confirmed_at: Option<DateTime<Utc>>,
    used_at: Option<DateTime<Utc>>,
}

fn decode(row: IntentRow) -> anyhow::Result<ConnectionIntent> {
    Ok(ConnectionIntent {
        id: row.id,
        user_id: MacroUserIdStr::parse_from_str(&row.user_id)?.into_owned(),
        app_slug: row.app_slug,
        kind: row.kind.parse::<IntentKind>()?,
        purpose: row
            .purpose
            .map(|purpose| purpose.parse::<ConnectionPurpose>())
            .transpose()?,
        created_at: row.created_at,
        expires_at: row.expires_at,
        confirmed_at: row.confirmed_at,
        used_at: row.used_at,
    })
}

impl ConnectionIntents for PgConnectionRepo {
    #[tracing::instrument(skip(self, intent), fields(intent_id = %intent.id), err)]
    async fn create(
        &self,
        intent: &ConnectionIntent,
        max_per_hour: i64,
    ) -> Result<(), IntentError> {
        let mut tx = self.pool.begin().await.map_err(anyhow::Error::from)?;
        // Serialise one person's requests, so two at once cannot both pass
        // the hourly limit.
        sqlx::query!(
            "SELECT pg_advisory_xact_lock(hashtextextended('connection_intents:' || $1::text, 0))",
            intent.user_id.as_ref(),
        )
        .execute(&mut *tx)
        .await
        .map_err(anyhow::Error::from)?;
        let recent = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM connection_intents
               WHERE user_id = $1 AND created_at > $2"#,
            intent.user_id.as_ref(),
            intent.created_at - Duration::hours(1),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(anyhow::Error::from)?;
        if recent >= max_per_hour {
            return Err(IntentError::RateLimited);
        }
        let kind: &'static str = intent.kind.into();
        let purpose: Option<&'static str> = intent.purpose.map(Into::into);
        sqlx::query!(
            "INSERT INTO connection_intents (id, user_id, app_slug, kind, purpose, created_at, expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
            intent.id,
            intent.user_id.as_ref(),
            intent.app_slug,
            kind,
            purpose,
            intent.created_at,
            intent.expires_at,
        )
        .execute(&mut *tx)
        .await
        .map_err(anyhow::Error::from)?;
        tx.commit().await.map_err(anyhow::Error::from)?;
        Ok(())
    }

    #[tracing::instrument(skip(self), err)]
    async fn intent(
        &self,
        id: Uuid,
        user: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Option<ConnectionIntent>> {
        sqlx::query_as!(
            IntentRow,
            "SELECT id, user_id, app_slug, kind, purpose, created_at, expires_at, confirmed_at, used_at
             FROM connection_intents WHERE id = $1 AND user_id = $2",
            id,
            user.as_ref(),
        )
        .fetch_optional(&self.pool)
        .await?
        .map(decode)
        .transpose()
    }

    #[tracing::instrument(skip(self), err)]
    async fn confirm(
        &self,
        id: Uuid,
        user: &MacroUserIdStr<'static>,
        purpose: ConnectionPurpose,
        now: DateTime<Utc>,
    ) -> anyhow::Result<Option<ConnectionIntent>> {
        let purpose: &'static str = purpose.into();
        sqlx::query_as!(
            IntentRow,
            "UPDATE connection_intents SET purpose = $3, confirmed_at = $4
             WHERE id = $1 AND user_id = $2 AND kind = 'connect'
               AND used_at IS NULL AND expires_at > $4
             RETURNING id, user_id, app_slug, kind, purpose, created_at, expires_at, confirmed_at, used_at",
            id,
            user.as_ref(),
            purpose,
            now,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(decode)
        .transpose()
    }

    #[tracing::instrument(skip(self), err)]
    async fn consume(
        &self,
        id: Uuid,
        user: &MacroUserIdStr<'static>,
        kind: IntentKind,
        app_slug: &str,
        now: DateTime<Utc>,
    ) -> anyhow::Result<Option<ConnectionIntent>> {
        let kind: &'static str = kind.into();
        sqlx::query_as!(
            IntentRow,
            "UPDATE connection_intents SET used_at = $5
             WHERE id = $1 AND user_id = $2 AND kind = $3 AND app_slug = $4
               AND used_at IS NULL AND expires_at > $5
               AND (kind = 'disconnect' OR confirmed_at IS NOT NULL)
             RETURNING id, user_id, app_slug, kind, purpose, created_at, expires_at, confirmed_at, used_at",
            id,
            user.as_ref(),
            kind,
            app_slug,
            now,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(decode)
        .transpose()
    }

    #[tracing::instrument(skip(self), err)]
    async fn purposes(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<HashMap<String, ConnectionPurpose>> {
        let rows = sqlx::query!(
            "SELECT app_slug, purpose FROM pipedream_mcp_connections WHERE user_id = $1",
            user.as_ref(),
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| Ok((row.app_slug, row.purpose.parse::<ConnectionPurpose>()?)))
            .collect()
    }

    #[tracing::instrument(skip(self), err)]
    async fn set_purpose(
        &self,
        user: &MacroUserIdStr<'static>,
        app_slug: &str,
        purpose: ConnectionPurpose,
    ) -> anyhow::Result<()> {
        let purpose: &'static str = purpose.into();
        sqlx::query!(
            "UPDATE pipedream_mcp_connections SET purpose = $3, updated_at = now()
             WHERE user_id = $1 AND app_slug = $2",
            user.as_ref(),
            app_slug,
            purpose,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn one_time_connections(&self, limit: u32) -> anyhow::Result<Vec<OneTimeConnection>> {
        let rows = sqlx::query!(
            "SELECT user_id, app_slug, account_id, updated_at
             FROM pipedream_mcp_connections
             WHERE purpose = 'one_time_import'
             ORDER BY updated_at
             LIMIT $1",
            i64::from(limit),
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(OneTimeConnection {
                    user_id: MacroUserIdStr::parse_from_str(&row.user_id)?.into_owned(),
                    app_slug: row.app_slug,
                    account_id: row.account_id,
                    connected_at: row.updated_at,
                })
            })
            .collect()
    }

    async fn delete_one_time(&self, connection: &OneTimeConnection) -> anyhow::Result<bool> {
        let mut transaction = self.pool.begin().await?;
        let deleted = sqlx::query_scalar!(
            "DELETE FROM pipedream_mcp_connections
             WHERE user_id = $1 AND app_slug = $2 AND account_id = $3
               AND purpose = 'one_time_import' AND updated_at = $4
             RETURNING server_name",
            connection.user_id.as_ref(),
            connection.app_slug,
            connection.account_id,
            connection.connected_at,
        )
        .fetch_optional(&mut *transaction)
        .await?;
        let Some(server_name) = deleted else {
            return Ok(false);
        };
        sqlx::query!(
            "INSERT INTO one_time_disconnects (user_id, app_slug, account_id, server_name, disconnected_at)
             VALUES ($1, $2, $3, $4, now())
             ON CONFLICT (user_id, app_slug, account_id) DO UPDATE
             SET server_name = EXCLUDED.server_name, disconnected_at = EXCLUDED.disconnected_at",
            connection.user_id.as_ref(),
            connection.app_slug,
            connection.account_id,
            server_name,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(true)
    }

    async fn disconnected_after_import(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Vec<DisconnectedAfterImport>> {
        let rows = sqlx::query!(
            r#"SELECT app_slug AS "app_slug!", server_name AS "server_name!",
                      disconnected_at AS "disconnected_at!"
             FROM (
                 SELECT DISTINCT ON (gone.app_slug)
                        gone.app_slug, gone.server_name, gone.disconnected_at
                 FROM one_time_disconnects gone
                 WHERE gone.user_id = $1
                   AND gone.disconnected_at > now() - interval '90 days'
                   AND NOT EXISTS (
                       SELECT 1 FROM pipedream_mcp_connections connection
                       WHERE connection.user_id = gone.user_id
                         AND connection.app_slug = gone.app_slug
                   )
                 ORDER BY gone.app_slug, gone.disconnected_at DESC
             ) latest
             ORDER BY disconnected_at DESC"#,
            user.as_ref(),
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| DisconnectedAfterImport {
                app_slug: row.app_slug,
                server_name: row.server_name,
                disconnected_at: row.disconnected_at,
            })
            .collect())
    }

    async fn pending_provider_deletes(
        &self,
        limit: u32,
    ) -> anyhow::Result<Vec<PendingProviderDelete>> {
        let rows = sqlx::query!(
            "SELECT user_id, app_slug, account_id, provider_attempts
             FROM one_time_disconnects
             WHERE provider_deleted_at IS NULL
             ORDER BY last_attempt_at NULLS FIRST
             LIMIT $1",
            i64::from(limit),
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(PendingProviderDelete {
                    user_id: MacroUserIdStr::parse_from_str(&row.user_id)?.into_owned(),
                    app_slug: row.app_slug,
                    account_id: row.account_id,
                    attempts: u16::try_from(row.provider_attempts).unwrap_or(0),
                })
            })
            .collect()
    }

    async fn record_provider_delete(
        &self,
        pending: &PendingProviderDelete,
        deleted: bool,
    ) -> anyhow::Result<u16> {
        let attempts = sqlx::query_scalar!(
            "UPDATE one_time_disconnects
             SET provider_attempts = LEAST(provider_attempts + 1, 32767),
                 last_attempt_at = now(),
                 provider_deleted_at = CASE WHEN $4 THEN now() END
             WHERE user_id = $1 AND app_slug = $2 AND account_id = $3
               AND provider_deleted_at IS NULL
             RETURNING provider_attempts",
            pending.user_id.as_ref(),
            pending.app_slug,
            pending.account_id,
            deleted,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(attempts.map_or(pending.attempts, |n| u16::try_from(n).unwrap_or(u16::MAX)))
    }

    async fn mark_provider_delete_alerted(
        &self,
        pending: &PendingProviderDelete,
    ) -> anyhow::Result<bool> {
        let marked = sqlx::query!(
            "UPDATE one_time_disconnects SET alerted_at = now()
             WHERE user_id = $1 AND app_slug = $2 AND account_id = $3
               AND alerted_at IS NULL",
            pending.user_id.as_ref(),
            pending.app_slug,
            pending.account_id,
        )
        .execute(&self.pool)
        .await?;
        Ok(marked.rows_affected() > 0)
    }
}
