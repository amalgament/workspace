//! MacroDB storage for agent-action admission: the free daily allowance and
//! charged actions awaiting their batch.

#[cfg(test)]
mod test;

use chrono::NaiveDate;
use macro_auth::amalgament::PlatformOrgId;
use macro_user_id::user_id::MacroUserIdStr;
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::amalgament::{
    BridgeError,
    agent_actions::{AgentActionLedger, OutsideLimits, OutsideTake},
    credits::ActionUnits,
};

/// Agent actions over MacroDB.
pub struct PgAgentActionLedger {
    pool: PgPool,
}

impl PgAgentActionLedger {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl AgentActionLedger for PgAgentActionLedger {
    async fn take_free(
        &self,
        org: PlatformOrgId,
        day: NaiveDate,
        units: i64,
        allowance: i64,
    ) -> Result<i64, BridgeError> {
        if units <= 0 {
            return Ok(0);
        }
        // Lock today's row, grant what is left of the allowance, commit. Two
        // admissions for the same organization serialize on the row lock.
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        sqlx::query!(
            r#"
            INSERT INTO amalgament_agent_action_day (platform_org_id, day)
            VALUES ($1, $2)
            ON CONFLICT (platform_org_id, day) DO NOTHING
            "#,
            org.as_uuid(),
            day,
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        let used = sqlx::query_scalar!(
            r#"
            SELECT free_used FROM amalgament_agent_action_day
            WHERE platform_org_id = $1 AND day = $2
            FOR UPDATE
            "#,
            org.as_uuid(),
            day,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        let granted = units.min((allowance - used).max(0));
        if granted > 0 {
            sqlx::query!(
                r#"
                UPDATE amalgament_agent_action_day SET free_used = free_used + $3
                WHERE platform_org_id = $1 AND day = $2
                "#,
                org.as_uuid(),
                day,
                granted,
            )
            .execute(&mut *tx)
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        }
        tx.commit().await.map_err(|_| BridgeError::Unavailable)?;
        Ok(granted)
    }

    async fn take_staff(
        &self,
        org: PlatformOrgId,
        day: NaiveDate,
        units: i64,
        cap: i64,
    ) -> Result<bool, BridgeError> {
        if units <= 0 {
            return Ok(true);
        }
        // One statement: create today's row or add to it, but only while the
        // total stays within the cap. No row back means the cap refused it.
        let counted = sqlx::query_scalar!(
            r#"
            INSERT INTO amalgament_agent_action_day AS d (platform_org_id, day, staff_writes)
            SELECT $1, $2, $3::BIGINT WHERE $3::BIGINT <= $4::BIGINT
            ON CONFLICT (platform_org_id, day) DO UPDATE
                SET staff_writes = d.staff_writes + EXCLUDED.staff_writes
                WHERE d.staff_writes + EXCLUDED.staff_writes <= $4::BIGINT
            RETURNING staff_writes
            "#,
            org.as_uuid(),
            day,
            units,
            cap,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(counted.is_some())
    }

    async fn return_free(
        &self,
        org: PlatformOrgId,
        day: NaiveDate,
        units: i64,
    ) -> Result<(), BridgeError> {
        if units <= 0 {
            return Ok(());
        }
        sqlx::query!(
            r#"
            UPDATE amalgament_agent_action_day
            SET free_used = GREATEST(free_used - $3, 0)
            WHERE platform_org_id = $1 AND day = $2
            "#,
            org.as_uuid(),
            day,
            units,
        )
        .execute(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(())
    }

    async fn record(
        &self,
        org: PlatformOrgId,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        units: ActionUnits,
        settled: bool,
    ) -> Result<Uuid, BridgeError> {
        let id = Uuid::now_v7();
        sqlx::query!(
            r#"
            INSERT INTO amalgament_agent_action (id, platform_org_id, macro_user_id, tool, writes, bulk_units, import_units, outside_calls, outside_premium_calls, settled_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, CASE WHEN $10 THEN NOW() END)
            "#,
            id,
            org.as_uuid(),
            user.as_ref(),
            tool,
            units.writes,
            units.bulk_units,
            units.import_units,
            units.outside_calls,
            units.outside_premium_calls,
            settled,
        )
        .execute(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(id)
    }

    async fn finish(
        &self,
        action: Uuid,
        user: &MacroUserIdStr<'static>,
        succeeded: bool,
    ) -> Result<bool, BridgeError> {
        let changed = if succeeded {
            sqlx::query!(
                r#"
                UPDATE amalgament_agent_action SET settled_at = NOW()
                WHERE id = $1 AND macro_user_id = $2
                  AND settled_at IS NULL AND amalgament_charge_batch_id IS NULL
                "#,
                action,
                user.as_ref(),
            )
            .execute(&self.pool)
            .await
        } else {
            sqlx::query!(
                r#"
                DELETE FROM amalgament_agent_action
                WHERE id = $1 AND macro_user_id = $2
                  AND settled_at IS NULL AND amalgament_charge_batch_id IS NULL
                "#,
                action,
                user.as_ref(),
            )
            .execute(&self.pool)
            .await
        }
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(changed.rows_affected() > 0)
    }

    async fn take_outside(
        &self,
        org: PlatformOrgId,
        day: NaiveDate,
        run: Option<Uuid>,
        limits: OutsideLimits,
    ) -> Result<OutsideTake, BridgeError> {
        // Lock today's row, count the call if the cap has room and take a
        // free one if any is left, commit. Two admissions for the same
        // organization serialize on the row lock.
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        sqlx::query!(
            r#"
            INSERT INTO amalgament_agent_action_day (platform_org_id, day)
            VALUES ($1, $2)
            ON CONFLICT (platform_org_id, day) DO NOTHING
            "#,
            org.as_uuid(),
            day,
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        // The day row is locked first, so admissions for one organization
        // serialize before they touch a run's row.
        let today = sqlx::query!(
            r#"
            SELECT outside_calls, outside_free_used FROM amalgament_agent_action_day
            WHERE platform_org_id = $1 AND day = $2
            FOR UPDATE
            "#,
            org.as_uuid(),
            day,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        if today.outside_calls >= limits.daily_cap {
            tx.commit().await.map_err(|_| BridgeError::Unavailable)?;
            return Ok(OutsideTake::CapReached);
        }
        if let Some(run) = run {
            let calls = sqlx::query_scalar!(
                r#"
                INSERT INTO amalgament_outside_action_run (run_id, platform_org_id)
                VALUES ($1, $2)
                ON CONFLICT (run_id) DO UPDATE SET run_id = EXCLUDED.run_id
                RETURNING calls
                "#,
                run,
                org.as_uuid(),
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(|_| BridgeError::Unavailable)?;
            if calls >= limits.per_run_cap {
                tx.commit().await.map_err(|_| BridgeError::Unavailable)?;
                return Ok(OutsideTake::RunCapReached);
            }
            sqlx::query!(
                r#"
                UPDATE amalgament_outside_action_run SET calls = calls + 1
                WHERE run_id = $1
                "#,
                run,
            )
            .execute(&mut *tx)
            .await
            .map_err(|_| BridgeError::Unavailable)?;
            // A run lasts minutes; its row is not needed after a day.
            sqlx::query!(
                r#"
                DELETE FROM amalgament_outside_action_run
                WHERE platform_org_id = $1 AND created_at < NOW() - interval '1 day'
                "#,
                org.as_uuid(),
            )
            .execute(&mut *tx)
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        }
        let free = today.outside_free_used < limits.free_per_day;
        sqlx::query!(
            r#"
            UPDATE amalgament_agent_action_day
            SET outside_calls = outside_calls + 1,
                outside_free_used = outside_free_used + CASE WHEN $3 THEN 1 ELSE 0 END
            WHERE platform_org_id = $1 AND day = $2
            "#,
            org.as_uuid(),
            day,
            free,
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        tx.commit().await.map_err(|_| BridgeError::Unavailable)?;
        Ok(if free {
            OutsideTake::Free {
                used: today.outside_free_used + 1,
            }
        } else {
            OutsideTake::Charged
        })
    }

    async fn return_outside_free(
        &self,
        org: PlatformOrgId,
        day: NaiveDate,
    ) -> Result<(), BridgeError> {
        sqlx::query!(
            r#"
            UPDATE amalgament_agent_action_day
            SET outside_free_used = GREATEST(outside_free_used - 1, 0)
            WHERE platform_org_id = $1 AND day = $2
            "#,
            org.as_uuid(),
            day,
        )
        .execute(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(())
    }
}
