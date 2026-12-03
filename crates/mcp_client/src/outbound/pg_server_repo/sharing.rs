//! [`ServerShares`] over `mcp_server_shares`, `mcp_server_share_uses` and
//! `mcp_server_share_hidden`, and team membership read from `team_user` and
//! `amalgament_staff_seat`.

use chrono::{DateTime, Utc};
use macro_user_id::cowlike::CowLike;
use uuid::Uuid;

use super::PgServerRepo;
use crate::domain::models::{
    MacroUserIdStr, ServerShare, ServerShareUse, ShareGrantee, ShareMode, ShareUseCounts,
    TeamMembership, UseOutcome,
};
use crate::domain::ports::ServerShares;
use crate::domain::service::sharing::within_limits;

#[cfg(test)]
mod test;

struct ShareRow {
    id: Uuid,
    owner_id: String,
    server_url: String,
    team_id: Uuid,
    grantee_id: Option<String>,
    mode: String,
    granted_by: String,
    created_at: DateTime<Utc>,
    revoked_at: Option<DateTime<Utc>>,
}

fn user(id: &str) -> anyhow::Result<MacroUserIdStr<'static>> {
    Ok(MacroUserIdStr::parse_from_str(id)?.into_owned())
}

fn decode_share(row: ShareRow) -> anyhow::Result<ServerShare> {
    Ok(ServerShare {
        id: row.id,
        owner_id: user(&row.owner_id)?,
        server_url: row.server_url,
        team_id: row.team_id,
        grantee: match row.grantee_id {
            None => ShareGrantee::Team,
            Some(member) => ShareGrantee::Member(user(&member)?),
        },
        mode: row.mode.parse::<ShareMode>()?,
        granted_by: user(&row.granted_by)?,
        created_at: row.created_at,
        revoked_at: row.revoked_at,
    })
}

struct UseRow {
    id: Uuid,
    share_id: Option<Uuid>,
    owner_id: String,
    server_url: String,
    grantee_id: String,
    tool: String,
    read_only: bool,
    outcome: String,
    used_at: DateTime<Utc>,
}

fn decode_use(row: UseRow) -> anyhow::Result<ServerShareUse> {
    Ok(ServerShareUse {
        id: row.id,
        share_id: row.share_id,
        owner_id: user(&row.owner_id)?,
        server_url: row.server_url,
        grantee_id: user(&row.grantee_id)?,
        tool: row.tool,
        read_only: row.read_only,
        outcome: row.outcome.parse::<UseOutcome>()?,
        used_at: row.used_at,
    })
}

fn grantee_id(grantee: &ShareGrantee) -> Option<&str> {
    match grantee {
        ShareGrantee::Team => None,
        ShareGrantee::Member(member) => Some(member.as_ref()),
    }
}

impl ServerShares for PgServerRepo {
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
    async fn insert_share(&self, share: &ServerShare) -> anyhow::Result<()> {
        let mut tx = self.pool.begin().await?;
        let grantee = grantee_id(&share.grantee);
        sqlx::query!(
            r#"
            UPDATE mcp_server_shares SET revoked_at = GREATEST($4, created_at)
            WHERE owner_id = $1 AND server_url = $2
                AND COALESCE(grantee_id, '') = COALESCE($3::text, '')
                AND revoked_at IS NULL
            "#,
            share.owner_id.as_ref(),
            share.server_url,
            grantee,
            share.created_at,
        )
        .execute(&mut *tx)
        .await?;
        let mode: &'static str = share.mode.into();
        sqlx::query!(
            r#"
            INSERT INTO mcp_server_shares
                (id, owner_id, server_url, team_id, grantee_id, mode, granted_by, created_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            "#,
            share.id,
            share.owner_id.as_ref(),
            share.server_url,
            share.team_id,
            grantee,
            mode,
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
            UPDATE mcp_server_shares SET revoked_at = GREATEST($3, created_at)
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
    async fn live_shares_by(
        &self,
        owner: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Vec<ServerShare>> {
        sqlx::query_as!(
            ShareRow,
            r#"
            SELECT id, owner_id, server_url, team_id, grantee_id, mode, granted_by, created_at,
                revoked_at
            FROM mcp_server_shares
            WHERE owner_id = $1 AND revoked_at IS NULL
            ORDER BY created_at, id
            "#,
            owner.as_ref(),
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(decode_share)
        .collect()
    }

    #[tracing::instrument(skip(self), err)]
    async fn live_shares_reaching(
        &self,
        grantee: &MacroUserIdStr<'static>,
        team_id: Uuid,
    ) -> anyhow::Result<Vec<ServerShare>> {
        sqlx::query_as!(
            ShareRow,
            r#"
            SELECT id, owner_id, server_url, team_id, grantee_id, mode, granted_by, created_at,
                revoked_at
            FROM mcp_server_shares
            WHERE revoked_at IS NULL
                AND (grantee_id = $1 OR (grantee_id IS NULL AND team_id = $2))
            ORDER BY created_at, id
            "#,
            grantee.as_ref(),
            team_id,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(decode_share)
        .collect()
    }

    #[tracing::instrument(skip(self, record), fields(share_id = ?record.share_id), err)]
    async fn record_use(&self, record: &ServerShareUse) -> anyhow::Result<()> {
        insert_use(&self.pool, record).await
    }

    #[tracing::instrument(skip(self), err)]
    async fn finish_use(&self, id: Uuid, outcome: UseOutcome) -> anyhow::Result<()> {
        let outcome: &'static str = outcome.into();
        sqlx::query!(
            "UPDATE mcp_server_share_uses SET outcome = $2 WHERE id = $1 AND outcome = 'pending'",
            id,
            outcome,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    #[tracing::instrument(skip(self, record), fields(share_id = ?record.share_id), err)]
    async fn reserve_use(
        &self,
        record: &ServerShareUse,
        minute_ago: DateTime<Utc>,
        day_start: DateTime<Utc>,
    ) -> anyhow::Result<bool> {
        let mut transaction = self.pool.begin().await?;
        // One reservation at a time per server (owner, URL): the count
        // below then sees every use a reserver before it committed, so the
        // limits hold under concurrent calls.
        let key = format!(
            "mcp-server-share-uses:{}:{}",
            record.owner_id.as_ref(),
            record.server_url
        );
        sqlx::query!("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", key)
            .execute(&mut *transaction)
            .await?;
        let row = sqlx::query!(
            r#"
            SELECT
                COUNT(*) FILTER (WHERE share_id = $1 AND used_at >= $2) AS "last_minute!",
                COUNT(*) FILTER (WHERE used_at >= $2) AS "server_last_minute!",
                COUNT(*) FILTER (WHERE used_at >= $3) AS "today!",
                COUNT(*) FILTER (WHERE used_at >= $3 AND NOT read_only) AS "writes_today!"
            FROM mcp_server_share_uses
            WHERE owner_id = $4 AND server_url = $5
                AND outcome <> 'refused' AND used_at >= LEAST($2, $3)
            "#,
            record.share_id,
            minute_ago,
            day_start,
            record.owner_id.as_ref(),
            record.server_url,
        )
        .fetch_one(&mut *transaction)
        .await?;
        let count = |n: i64| u32::try_from(n).unwrap_or(u32::MAX);
        let counts = ShareUseCounts {
            last_minute: count(row.last_minute),
            connection_last_minute: count(row.server_last_minute),
            today: count(row.today),
            writes_today: count(row.writes_today),
        };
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
            "DELETE FROM mcp_server_share_uses WHERE used_at < $1",
            cutoff,
        )
        .execute(&self.pool)
        .await?
        .rows_affected())
    }

    #[tracing::instrument(skip(self, server_url), err)]
    async fn uses_of(
        &self,
        owner: &MacroUserIdStr<'static>,
        server_url: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<ServerShareUse>> {
        sqlx::query_as!(
            UseRow,
            r#"
            SELECT id, share_id, owner_id, server_url, grantee_id, tool, read_only, outcome,
                used_at
            FROM mcp_server_share_uses
            WHERE owner_id = $1 AND server_url = $2
            ORDER BY used_at DESC, id DESC
            LIMIT $3
            "#,
            owner.as_ref(),
            server_url,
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
    ) -> anyhow::Result<Vec<ServerShareUse>> {
        sqlx::query_as!(
            UseRow,
            r#"
            SELECT id, share_id, owner_id, server_url, grantee_id, tool, read_only, outcome,
                used_at
            FROM mcp_server_share_uses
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

    #[tracing::instrument(skip(self, server_url), err)]
    async fn set_hidden(
        &self,
        grantee: &MacroUserIdStr<'static>,
        owner: &MacroUserIdStr<'static>,
        server_url: &str,
        hidden: bool,
        now: DateTime<Utc>,
    ) -> anyhow::Result<()> {
        if hidden {
            sqlx::query!(
                r#"
                INSERT INTO mcp_server_share_hidden (grantee_id, owner_id, server_url, hidden_at)
                VALUES ($1, $2, $3, $4)
                ON CONFLICT (grantee_id, owner_id, server_url) DO NOTHING
                "#,
                grantee.as_ref(),
                owner.as_ref(),
                server_url,
                now,
            )
            .execute(&self.pool)
            .await?;
        } else {
            sqlx::query!(
                r#"
                DELETE FROM mcp_server_share_hidden
                WHERE grantee_id = $1 AND owner_id = $2 AND server_url = $3
                "#,
                grantee.as_ref(),
                owner.as_ref(),
                server_url,
            )
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    #[tracing::instrument(skip(self), err)]
    async fn hidden_by(
        &self,
        grantee: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Vec<(String, String)>> {
        Ok(sqlx::query!(
            "SELECT owner_id, server_url FROM mcp_server_share_hidden WHERE grantee_id = $1",
            grantee.as_ref(),
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| (row.owner_id, row.server_url))
        .collect())
    }
}

async fn insert_use<'e, E: sqlx::PgExecutor<'e>>(
    executor: E,
    record: &ServerShareUse,
) -> anyhow::Result<()> {
    let outcome: &'static str = record.outcome.into();
    sqlx::query!(
        r#"
        INSERT INTO mcp_server_share_uses
            (id, share_id, owner_id, server_url, grantee_id, tool, read_only, outcome, used_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        "#,
        record.id,
        record.share_id,
        record.owner_id.as_ref(),
        record.server_url,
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
