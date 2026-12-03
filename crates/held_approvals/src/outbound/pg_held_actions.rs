//! Held actions in Postgres (`held_action`). Each change is one conditional
//! `UPDATE ... RETURNING`, so two replicas never decide or claim one twice.

use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;
use sqlx::PgPool;

use crate::domain::model::{HeldAction, HeldActionId, HeldStatus};
use crate::domain::ports::HeldActionStore;

#[cfg(test)]
mod test;

/// The store over the shared pool.
#[derive(Clone)]
pub struct PgHeldActions {
    pool: PgPool,
}

impl PgHeldActions {
    /// Over `pool`.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

/// Why the store failed.
#[derive(Debug, thiserror::Error)]
pub enum PgHeldActionsError {
    /// The query failed.
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    /// A stored row does not read back.
    #[error("held action row is malformed: {0}")]
    Malformed(String),
}

/// A `held_action` row as Postgres returns it.
struct HeldRow {
    id: uuid::Uuid,
    user_id: String,
    tool: String,
    arguments: serde_json::Value,
    binding: serde_json::Value,
    summary: String,
    requester: Option<String>,
    fingerprint: String,
    status: String,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    decided_at: Option<DateTime<Utc>>,
    used_at: Option<DateTime<Utc>>,
}

fn held(row: HeldRow) -> Result<HeldAction, PgHeldActionsError> {
    Ok(HeldAction {
        id: HeldActionId(row.id),
        user: MacroUserIdStr::try_from(row.user_id)
            .map_err(|_| PgHeldActionsError::Malformed("user_id".to_owned()))?,
        tool: row.tool,
        arguments: row.arguments,
        binding: row.binding,
        summary: row.summary,
        requester: row.requester,
        fingerprint: row.fingerprint,
        status: row
            .status
            .parse::<HeldStatus>()
            .map_err(|_| PgHeldActionsError::Malformed(row.status.clone()))?,
        created_at: row.created_at,
        expires_at: row.expires_at,
        decided_at: row.decided_at,
        used_at: row.used_at,
    })
}

impl HeldActionStore for PgHeldActions {
    type Err = PgHeldActionsError;

    #[tracing::instrument(skip_all, fields(held_action_id = %held.id), err)]
    async fn insert(&self, held: &HeldAction) -> Result<HeldAction, Self::Err> {
        let user = held.user.to_string();
        let mut transaction = self.pool.begin().await?;
        // Holds of this call whose time ran out no longer count.
        sqlx::query!(
            "UPDATE held_action SET status = 'expired' \
             WHERE user_id = $1 AND fingerprint = $2 \
             AND status IN ('pending', 'approved', 'declined') AND expires_at <= $3",
            user,
            held.fingerprint,
            held.created_at,
        )
        .execute(&mut *transaction)
        .await?;
        // One active hold per person and call (`held_action_active_idx`): a
        // concurrent identical call keeps the one already there.
        let inserted = sqlx::query_as!(
            HeldRow,
            "INSERT INTO held_action (id, user_id, tool, arguments, binding, summary, requester, \
             fingerprint, status, created_at, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) \
             ON CONFLICT (user_id, fingerprint) \
             WHERE status IN ('pending', 'approved', 'declined') DO NOTHING \
             RETURNING id, user_id, tool, arguments, binding, summary, requester, fingerprint, status, created_at, expires_at, decided_at, used_at",
            held.id.0,
            user,
            held.tool,
            held.arguments,
            held.binding,
            held.summary,
            held.requester,
            held.fingerprint,
            held.status.to_string(),
            held.created_at,
            held.expires_at,
        )
        .fetch_optional(&mut *transaction)
        .await?;
        let stored = match inserted {
            Some(row) => row,
            None => {
                sqlx::query_as!(
                    HeldRow,
                    "SELECT id, user_id, tool, arguments, binding, summary, requester, fingerprint, status, created_at, expires_at, decided_at, used_at FROM held_action \
                     WHERE user_id = $1 AND fingerprint = $2 \
                     AND status IN ('pending', 'approved', 'declined')",
                    user,
                    held.fingerprint,
                )
                .fetch_one(&mut *transaction)
                .await?
            }
        };
        transaction.commit().await?;
        crate::outbound::pg_held_actions::held(stored)
    }

    #[tracing::instrument(skip_all, fields(held_action_id = %id), err)]
    async fn get(&self, id: HeldActionId) -> Result<Option<HeldAction>, Self::Err> {
        sqlx::query_as!(
            HeldRow,
            "SELECT id, user_id, tool, arguments, binding, summary, requester, fingerprint, status, created_at, expires_at, decided_at, used_at FROM held_action WHERE id = $1",
            id.0,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(held)
        .transpose()
    }

    #[tracing::instrument(skip_all, err)]
    async fn latest(
        &self,
        user: &MacroUserIdStr<'static>,
        fingerprint: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<HeldAction>, Self::Err> {
        sqlx::query_as!(
            HeldRow,
            "SELECT id, user_id, tool, arguments, binding, summary, requester, fingerprint, status, created_at, expires_at, decided_at, used_at FROM held_action \
             WHERE user_id = $1 AND fingerprint = $2 AND expires_at > $3 \
             AND status IN ('pending', 'approved', 'declined') \
             ORDER BY created_at DESC LIMIT 1",
            user.to_string(),
            fingerprint,
            now,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(held)
        .transpose()
    }

    #[tracing::instrument(skip_all, fields(held_action_id = %id, approve), err)]
    async fn decide(
        &self,
        id: HeldActionId,
        user: &MacroUserIdStr<'static>,
        approve: bool,
        now: DateTime<Utc>,
    ) -> Result<Option<HeldAction>, Self::Err> {
        let status = if approve {
            HeldStatus::Approved
        } else {
            HeldStatus::Declined
        };
        sqlx::query_as!(
            HeldRow,
            "UPDATE held_action SET status = $3, decided_at = $4 \
             WHERE id = $1 AND user_id = $2 AND status = 'pending' AND expires_at > $4 \
             RETURNING id, user_id, tool, arguments, binding, summary, requester, fingerprint, status, created_at, expires_at, decided_at, used_at",
            id.0,
            user.to_string(),
            status.to_string(),
            now,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(held)
        .transpose()
    }

    #[tracing::instrument(skip_all, fields(held_action_id = %id), err)]
    async fn claim(
        &self,
        id: HeldActionId,
        user: &MacroUserIdStr<'static>,
        fingerprint: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, Self::Err> {
        let claimed = sqlx::query!(
            "UPDATE held_action SET status = 'used', used_at = $4 \
             WHERE id = $1 AND user_id = $2 AND fingerprint = $3 AND status = 'approved' \
             AND expires_at > $4",
            id.0,
            user.to_string(),
            fingerprint,
            now,
        )
        .execute(&self.pool)
        .await?;
        Ok(claimed.rows_affected() == 1)
    }
}
