//! [`ConnectionShares`] over `connection_shares` and `connection_share_uses`,
//! and team membership read from `team_user` and `amalgament_staff_seat`.

use chrono::{DateTime, Utc};
use macro_user_id::cowlike::CowLike;
use uuid::Uuid;

use super::PgConnectionRepo;
use crate::domain::models::{
    ConnectionShare, MacroUserIdStr, ShareGrantee, ShareMode, ShareUse, ShareUseCounts,
    SharedConnection, TeamMembership, UseOutcome,
};
use crate::domain::ports::ConnectionShares;
use crate::domain::service::sharing::within_limits;

#[cfg(test)]
mod test;

struct ShareRow {
    id: Uuid,
    owner_id: String,
    app_slug: String,
    account_id: String,
    team_id: Uuid,
    grantee_id: Option<String>,
    mode: String,
    routine_id: Option<Uuid>,
    granted_by: String,
    created_at: DateTime<Utc>,
    revoked_at: Option<DateTime<Utc>>,
}

fn user(id: &str) -> anyhow::Result<MacroUserIdStr<'static>> {
    Ok(MacroUserIdStr::parse_from_str(id)?.into_owned())
}

fn decode_share(row: ShareRow) -> anyhow::Result<ConnectionShare> {
    Ok(ConnectionShare {
        id: row.id,
        owner_id: user(&row.owner_id)?,
        app_slug: row.app_slug,
        account_id: row.account_id,
        team_id: row.team_id,
        grantee: match row.grantee_id {
            None => ShareGrantee::Team,
            Some(member) => ShareGrantee::Member(user(&member)?),
        },
        mode: row.mode.parse::<ShareMode>()?,
        routine_id: row.routine_id,
        granted_by: user(&row.granted_by)?,
        created_at: row.created_at,
        revoked_at: row.revoked_at,
    })
}

struct UseRow {
    id: Uuid,
    share_id: Option<Uuid>,
    owner_id: String,
    app_slug: String,
    account_id: String,
    grantee_id: String,
    tool: String,
    read_only: bool,
    outcome: String,
    used_at: DateTime<Utc>,
}

fn decode_use(row: UseRow) -> anyhow::Result<ShareUse> {
    Ok(ShareUse {
        id: row.id,
        share_id: row.share_id,
        owner_id: user(&row.owner_id)?,
        app_slug: row.app_slug,
        account_id: row.account_id,
        grantee_id: user(&row.grantee_id)?,
        tool: row.tool,
        read_only: row.read_only,
        outcome: row.outcome.parse::<UseOutcome>()?,
        used_at: row.used_at,
    })
}

/// Live grants, skipping any whose mode this build does not know (a newer
/// build's), so one such row never fails every grant beside it.
fn decode_live(rows: Vec<ShareRow>) -> anyhow::Result<Vec<ConnectionShare>> {
    rows.into_iter()
        .filter(|row| {
            let known = row.mode.parse::<ShareMode>().is_ok();
            if !known {
                tracing::warn!(share_id = %row.id, "skipped a shared connection grant of an unknown mode");
            }
            known
        })
        .map(decode_share)
        .collect()
}

/// Every mode of the same kind as `mode` (for people, or for routines): the
/// grants sharing again may replace. A mode this build does not know is of
/// neither kind, so it is never replaced.
fn modes_of_kind(mode: ShareMode) -> &'static [&'static str] {
    match mode {
        ShareMode::ReadOnly | ShareMode::ReadWrite => &["read_only", "read_write"],
        ShareMode::RoutineDrafts => &["routine_drafts"],
    }
}

fn grantee_id(grantee: &ShareGrantee) -> Option<&str> {
    match grantee {
        ShareGrantee::Team => None,
        ShareGrantee::Member(member) => Some(member.as_ref()),
    }
}

impl ConnectionShares for PgConnectionRepo {
    #[tracing::instrument(skip(self), err)]
    async fn membership(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Option<TeamMembership>> {
        let row = sqlx::query!(
            r#"
            SELECT tu.team_id,
                EXISTS (SELECT 1 FROM amalgament_staff_seat s WHERE s.macro_user_id = tu.user_id)
                    AS "staff_seat!"
            FROM team_user tu
            WHERE tu.user_id = $1
            "#,
            user.as_ref(),
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| TeamMembership {
            team_id: row.team_id,
            staff_seat: row.staff_seat,
        }))
    }

    #[tracing::instrument(skip(self, share), fields(share_id = %share.id), err)]
    async fn insert_share(&self, share: &ConnectionShare) -> anyhow::Result<()> {
        let mut tx = self.pool.begin().await?;
        let grantee = grantee_id(&share.grantee);
        sqlx::query!(
            r#"
            UPDATE connection_shares SET revoked_at = $4
            WHERE owner_id = $1 AND app_slug = $2
                AND COALESCE(grantee_id, '') = COALESCE($3::text, '')
                AND mode = ANY($5::text[])
                AND routine_id IS NOT DISTINCT FROM $6
                AND revoked_at IS NULL
            "#,
            share.owner_id.as_ref(),
            share.app_slug,
            grantee,
            share.created_at,
            modes_of_kind(share.mode) as &[&str],
            share.routine_id,
        )
        .execute(&mut *tx)
        .await?;
        let mode: &'static str = share.mode.into();
        sqlx::query!(
            r#"
            INSERT INTO connection_shares
                (id, owner_id, app_slug, account_id, team_id, grantee_id, mode, routine_id,
                 granted_by, created_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            "#,
            share.id,
            share.owner_id.as_ref(),
            share.app_slug,
            share.account_id,
            share.team_id,
            grantee,
            mode,
            share.routine_id,
            share.granted_by.as_ref(),
            share.created_at,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    #[tracing::instrument(skip(self), err)]
    async fn revoke_share(
        &self,
        owner: &MacroUserIdStr<'static>,
        share_id: Uuid,
        now: DateTime<Utc>,
    ) -> anyhow::Result<bool> {
        let revoked = sqlx::query!(
            r#"
            UPDATE connection_shares SET revoked_at = $3
            WHERE id = $1 AND owner_id = $2 AND revoked_at IS NULL
            "#,
            share_id,
            owner.as_ref(),
            now,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(revoked > 0)
    }

    #[tracing::instrument(skip(self), err)]
    async fn live_shares_of(
        &self,
        owner: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> anyhow::Result<Vec<ConnectionShare>> {
        sqlx::query_as!(
            ShareRow,
            r#"
            SELECT id, owner_id, app_slug, account_id, team_id, grantee_id, mode, routine_id,
                granted_by, created_at, revoked_at
            FROM connection_shares
            WHERE owner_id = $1 AND app_slug = $2 AND revoked_at IS NULL
            ORDER BY created_at, id
            "#,
            owner.as_ref(),
            app_slug,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(anyhow::Error::from)
        .and_then(decode_live)
    }

    #[tracing::instrument(skip(self), err)]
    async fn live_shares_reaching(
        &self,
        grantee: &MacroUserIdStr<'static>,
        team_id: Uuid,
    ) -> anyhow::Result<Vec<ConnectionShare>> {
        sqlx::query_as!(
            ShareRow,
            r#"
            SELECT id, owner_id, app_slug, account_id, team_id, grantee_id, mode, routine_id,
                granted_by, created_at, revoked_at
            FROM connection_shares
            WHERE revoked_at IS NULL
                AND (grantee_id = $1 OR (grantee_id IS NULL AND team_id = $2))
            ORDER BY created_at, id
            "#,
            grantee.as_ref(),
            team_id,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(anyhow::Error::from)
        .and_then(decode_live)
    }

    #[tracing::instrument(skip(self, record), fields(share_id = ?record.share_id), err)]
    async fn record_use(&self, record: &ShareUse) -> anyhow::Result<()> {
        insert_use(&self.pool, record).await
    }

    #[tracing::instrument(skip(self), err)]
    async fn finish_use(&self, id: Uuid, outcome: UseOutcome) -> anyhow::Result<()> {
        let outcome: &'static str = outcome.into();
        sqlx::query!(
            "UPDATE connection_share_uses SET outcome = $2 WHERE id = $1 AND outcome = 'pending'",
            id,
            outcome,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    #[tracing::instrument(skip(self), err)]
    async fn share_use_counts(
        &self,
        shared: &SharedConnection,
        minute_ago: DateTime<Utc>,
        day_start: DateTime<Utc>,
    ) -> anyhow::Result<ShareUseCounts> {
        use_counts(
            &self.pool,
            Some(shared.share_id),
            &shared.connection.user_id,
            &shared.connection.app_slug,
            &shared.connection.account_id,
            minute_ago,
            day_start,
        )
        .await
    }

    #[tracing::instrument(skip(self, record), fields(share_id = ?record.share_id), err)]
    async fn reserve_use(
        &self,
        record: &ShareUse,
        minute_ago: DateTime<Utc>,
        day_start: DateTime<Utc>,
    ) -> anyhow::Result<bool> {
        let mut transaction = self.pool.begin().await?;
        // One reservation at a time per connection (owner, app, account):
        // the count below then sees every use a reserver before it
        // committed, so the limits hold under concurrent calls.
        let key = format!(
            "connection-share-uses:{}:{}:{}",
            record.owner_id.as_ref(),
            record.app_slug,
            record.account_id
        );
        sqlx::query!("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", key)
            .execute(&mut *transaction)
            .await?;
        let counts = use_counts(
            &mut *transaction,
            record.share_id,
            &record.owner_id,
            &record.app_slug,
            &record.account_id,
            minute_ago,
            day_start,
        )
        .await?;
        if !within_limits(&counts, record.read_only) {
            return Ok(false);
        }
        insert_use(&mut *transaction, record).await?;
        transaction.commit().await?;
        Ok(true)
    }

    #[tracing::instrument(skip(self), err)]
    async fn delete_uses_before(&self, cutoff: DateTime<Utc>) -> anyhow::Result<u64> {
        Ok(sqlx::query!(
            "DELETE FROM connection_share_uses WHERE used_at < $1",
            cutoff,
        )
        .execute(&self.pool)
        .await?
        .rows_affected())
    }

    #[tracing::instrument(skip(self), err)]
    async fn uses_of(
        &self,
        owner: &MacroUserIdStr<'static>,
        app_slug: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<ShareUse>> {
        sqlx::query_as!(
            UseRow,
            r#"
            SELECT id, share_id, owner_id, app_slug, account_id, grantee_id, tool, read_only, outcome,
                used_at
            FROM connection_share_uses
            WHERE owner_id = $1 AND app_slug = $2
            ORDER BY used_at DESC, id DESC
            LIMIT $3
            "#,
            owner.as_ref(),
            app_slug,
            i64::from(limit),
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(decode_use)
        .collect()
    }

    #[tracing::instrument(skip(self), err)]
    async fn uses_by(
        &self,
        grantee: &MacroUserIdStr<'static>,
        limit: u32,
    ) -> anyhow::Result<Vec<ShareUse>> {
        sqlx::query_as!(
            UseRow,
            r#"
            SELECT id, share_id, owner_id, app_slug, account_id, grantee_id, tool, read_only, outcome,
                used_at
            FROM connection_share_uses
            WHERE grantee_id = $1
            ORDER BY used_at DESC, id DESC
            LIMIT $2
            "#,
            grantee.as_ref(),
            i64::from(limit),
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(decode_use)
        .collect()
    }
}

async fn insert_use<'e, E: sqlx::PgExecutor<'e>>(
    executor: E,
    record: &ShareUse,
) -> anyhow::Result<()> {
    let outcome: &'static str = record.outcome.into();
    sqlx::query!(
        r#"
        INSERT INTO connection_share_uses
            (id, share_id, owner_id, app_slug, account_id, grantee_id, tool, read_only,
                outcome, used_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
        "#,
        record.id,
        record.share_id,
        record.owner_id.as_ref(),
        record.app_slug,
        record.account_id,
        record.grantee_id.as_ref(),
        record.tool,
        record.read_only,
        outcome,
        record.used_at,
    )
    .execute(executor)
    .await?;
    Ok(())
}

/// Calls that count toward a share's limits (not refused): through
/// `share_id` since `minute_ago`, and through any share of the connection
/// since `minute_ago` and since `day_start`.
async fn use_counts<'e, E: sqlx::PgExecutor<'e>>(
    executor: E,
    share_id: Option<Uuid>,
    owner: &MacroUserIdStr<'static>,
    app_slug: &str,
    account_id: &str,
    minute_ago: DateTime<Utc>,
    day_start: DateTime<Utc>,
) -> anyhow::Result<ShareUseCounts> {
    let row = sqlx::query!(
        r#"
        SELECT
            COUNT(*) FILTER (WHERE share_id = $1 AND used_at >= $2) AS "last_minute!",
            COUNT(*) FILTER (WHERE used_at >= $2) AS "connection_last_minute!",
            COUNT(*) FILTER (WHERE used_at >= $3) AS "today!",
            COUNT(*) FILTER (WHERE used_at >= $3 AND NOT read_only) AS "writes_today!"
        FROM connection_share_uses
        WHERE owner_id = $4 AND app_slug = $5 AND account_id = $6
            AND outcome <> 'refused' AND used_at >= LEAST($2, $3)
        "#,
        share_id,
        minute_ago,
        day_start,
        owner.as_ref(),
        app_slug,
        account_id,
    )
    .fetch_one(executor)
    .await?;
    let count = |n: i64| u32::try_from(n).unwrap_or(u32::MAX);
    Ok(ShareUseCounts {
        last_minute: count(row.last_minute),
        connection_last_minute: count(row.connection_last_minute),
        today: count(row.today),
        writes_today: count(row.writes_today),
    })
}
