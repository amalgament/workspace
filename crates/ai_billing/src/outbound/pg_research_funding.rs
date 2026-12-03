//! Research data on the platform's prepaid holds, at cost: each run is one or
//! more platform messages, each batch of data calls an attempt of its
//! message, held at its worst case, armed, trimmed to what treg reported and
//! settled once per message. See [`crate::domain::research`] for the model.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use authentication_service_client::{
    AuthServiceClient,
    amalgament_credits::{
        AiAttemptReceipt, SettleAiAttemptModel, SettleAiMessageLine, SettleAiMessageTier,
        TrimAiAttemptUsage,
    },
    error::AuthServiceClientError,
};
use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;
use macro_uuid::Uuid;
use sqlx::PgPool;

use super::pg_platform_funding::{
    StaffHold, db_integer, hold_staff_cost, nonnegative, settle_staff_cost,
};
use crate::domain::financial::MAX_MESSAGE_ATTEMPTS;
use crate::domain::research::{
    BatchOutcome, NewResearchRun, RESEARCH_MODEL, RESEARCH_TOKENS, ResearchBatch, ResearchFunding,
    ResearchFundingError, ResearchLimits, batch_cost_micros,
};

#[cfg(test)]
mod test;

/// The advisory-lock class of a team's research. AI uses 8401 and 8402,
/// sandbox time 8403. Every hold and settlement of a team's research takes
/// it, so two runs cannot both pass the team's daily limit.
const TEAM_RESEARCH_LOCK: i64 = 8404;

/// Research runs, messages and batches in MacroDB, funded on the platform.
pub struct PgResearchFunding {
    pool: PgPool,
    platform: Arc<AuthServiceClient>,
}

/// A batch as stored.
struct StoredBatch {
    batch_id: Uuid,
    message_id: Uuid,
    calls: i32,
    organization_id: Uuid,
    reservation_id: Uuid,
    amount_minor: i64,
    trimmed_minor: Option<i64>,
    state: String,
    staff: Option<StaffHold>,
}

impl PgResearchFunding {
    /// Construct only in a host that can reach the authenticated platform bridge.
    pub fn new(pool: PgPool, platform: Arc<AuthServiceClient>) -> Self {
        Self { pool, platform }
    }

    /// Runs left unsettled since before `opened_before`, oldest first: a host
    /// that died mid-run. Settling them charges what was spent.
    pub async fn unsettled_runs(
        &self,
        opened_before: chrono::DateTime<Utc>,
        limit: u16,
    ) -> Result<Vec<Uuid>, ResearchFundingError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT run_id FROM research_run
               WHERE settled_at IS NULL AND opened_at < $1
               ORDER BY opened_at LIMIT $2"#,
            opened_before,
            i64::from(limit),
        )
        .fetch_all(&self.pool)
        .await?)
    }

    async fn batch(&self, batch_id: Uuid) -> Result<StoredBatch, ResearchFundingError> {
        let row = sqlx::query!(
            r#"SELECT b.batch_id, b.message_id, b.calls, b.organization_id, b.reservation_id,
                      b.amount_minor, b.trimmed_minor, b.state,
                      b.staff_platform_user_id, b.staff_day
               FROM research_batch b WHERE b.batch_id = $1"#,
            batch_id,
        )
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| internal("no such research batch"))?;
        Ok(StoredBatch {
            batch_id: row.batch_id,
            message_id: row.message_id,
            calls: row.calls,
            organization_id: row.organization_id,
            reservation_id: row.reservation_id,
            amount_minor: row.amount_minor,
            trimmed_minor: row.trimmed_minor,
            state: row.state,
            staff: StaffHold::of(row.staff_platform_user_id, row.staff_day)
                .map_err(|_| internal("stored research batch has a broken staff hold"))?,
        })
    }

    /// Lower a finished batch's platform hold to its cost. Best effort: a
    /// hold left high only keeps more of the balance held until the message
    /// settles, never charges more.
    async fn trim(&self, batch: &StoredBatch, cost_micros: u64) {
        if batch.staff.is_some() {
            return;
        }
        let trimmed = self
            .platform
            .amalgament_trim_ai_attempt(
                batch.organization_id,
                batch.message_id,
                batch.batch_id,
                batch.reservation_id,
                TrimAiAttemptUsage {
                    input_tokens: 0,
                    cached_input_tokens: 0,
                    output_tokens: 0,
                    provider_cost_micros: cost_micros,
                },
                &research_attempt(),
            )
            .await;
        let amount = match trimmed {
            Ok(trimmed) => trimmed.amount_minor,
            Err(error) => {
                tracing::warn!(batch_id = %batch.batch_id, error = ?error, "research hold was not trimmed; it stays held until settlement");
                return;
            }
        };
        let current = batch.trimmed_minor.unwrap_or(batch.amount_minor);
        let Ok(amount) = db_integer(amount) else {
            return;
        };
        if amount == 0 || amount >= current {
            return;
        }
        if let Err(error) = sqlx::query!(
            r#"UPDATE research_batch SET trimmed_minor = $2
               WHERE batch_id = $1 AND COALESCE(trimmed_minor, amount_minor) > $2"#,
            batch.batch_id,
            amount,
        )
        .execute(&self.pool)
        .await
        {
            tracing::warn!(batch_id = %batch.batch_id, error = ?error, "trimmed research hold was not recorded");
        }
    }

    /// Settle one message of a run inside the caller's team-locked
    /// transaction: release holds whose calls never went out, charge the
    /// rest at cost (a batch never finished at its worst case), and record
    /// the charge. Returns the credits charged.
    async fn settle_message(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        message_id: Uuid,
    ) -> Result<u64, ResearchFundingError> {
        let batches = sqlx::query!(
            r#"SELECT batch_id, organization_id, reservation_id, max_cost_micros, cost_micros,
                      state, staff_platform_user_id, staff_day
               FROM research_batch WHERE message_id = $1 ORDER BY batch_id"#,
            message_id,
        )
        .fetch_all(&mut **tx)
        .await?;
        let mut groups = BTreeMap::<Uuid, (Vec<Uuid>, u64)>::new();
        for batch in batches {
            let staff = StaffHold::of(batch.staff_platform_user_id, batch.staff_day)
                .map_err(|_| internal("stored research batch has a broken staff hold"))?;
            let max_cost = nonnegative(batch.max_cost_micros)?;
            // What the batch costs: nothing if no call went out (never armed,
            // or proven unsent), what treg reported once finished, and the
            // held worst case if its calls may have reached treg unreported.
            let cost = match batch.state.as_str() {
                "held" | "unsent" => None,
                "finished" => {
                    Some(nonnegative(batch.cost_micros.ok_or_else(|| {
                        internal("a finished research batch has no cost")
                    })?)?)
                }
                _ => Some(max_cost),
            };
            if let Some(staff) = staff {
                // Listed staff: never charged; the real cost replaces what
                // the batch held against their daily cap.
                settle_staff_cost(tx, staff, max_cost, cost.unwrap_or(0))
                    .await
                    .map_err(|error| internal_report(error.to_string()))?;
                continue;
            }
            match cost {
                None => match self
                    .platform
                    .amalgament_release_ai_attempt(
                        batch.organization_id,
                        message_id,
                        batch.batch_id,
                        batch.reservation_id,
                    )
                    .await
                {
                    // Already gone (an unarmed hold expires) is the same outcome.
                    Ok(_)
                    | Err(AuthServiceClientError::Conflict | AuthServiceClientError::NotFound) => {}
                    Err(other) => return Err(platform(other)),
                },
                Some(cost) => {
                    let group = groups.entry(batch.organization_id).or_default();
                    group.0.push(batch.reservation_id);
                    group.1 = group
                        .1
                        .checked_add(cost)
                        .ok_or_else(|| internal("research cost overflow"))?;
                }
            }
        }
        let mut charged_minor = 0_u64;
        for (organization_id, (reservation_ids, cost)) in groups {
            let attempts = vec![research_attempt(); reservation_ids.len()];
            let charged = self
                .platform
                .amalgament_settle_ai_message(
                    organization_id,
                    message_id,
                    &reservation_ids,
                    SettleAiMessageLine {
                        // What an authentication service that predates
                        // attempt models uses; a current one prices every
                        // research attempt at cost.
                        tier: SettleAiMessageTier::Premium,
                        input_tokens: 0,
                        cached_input_tokens: 0,
                        output_tokens: 0,
                        provider_cost_micros: cost,
                    },
                    &attempts,
                )
                .await
                .map_err(platform)?
                .charged_minor;
            charged_minor = charged_minor
                .checked_add(charged)
                .ok_or_else(|| internal("research charge overflow"))?;
        }
        sqlx::query!(
            r#"UPDATE research_message SET settled_at = now(), charged_minor = $2
               WHERE message_id = $1 AND settled_at IS NULL"#,
            message_id,
            db_integer(charged_minor)?,
        )
        .execute(&mut **tx)
        .await?;
        Ok(charged_minor)
    }
}

impl ResearchFunding for PgResearchFunding {
    #[tracing::instrument(name = "research.open_run", err, skip_all, fields(run_id = %run.run_id, team_id = %run.team_id))]
    async fn open_run(&self, run: NewResearchRun<'_>) -> Result<(), ResearchFundingError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query!(
            "INSERT INTO research_run (run_id, team_id, user_id) VALUES ($1, $2, $3)",
            run.run_id,
            run.team_id,
            run.user.as_ref(),
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "INSERT INTO research_message (message_id, run_id, ordinal) VALUES ($1, $2, 0)",
            Uuid::now_v7(),
            run.run_id,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    #[tracing::instrument(name = "research.hold", err, skip(self, limits))]
    async fn hold(
        &self,
        run_id: Uuid,
        calls: u32,
        max_cost_micros: u64,
        limits: ResearchLimits,
    ) -> Result<ResearchBatch, ResearchFundingError> {
        if calls == 0 || max_cost_micros == 0 {
            return Err(internal(
                "a research batch makes calls and may cost something",
            ));
        }
        let mut tx = self.pool.begin().await?;
        let run = sqlx::query!(
            "SELECT team_id, user_id, closed_at FROM research_run WHERE run_id = $1",
            run_id,
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| internal("no such research run"))?;
        lock_team(&mut tx, run.team_id).await?;
        if run.closed_at.is_some() {
            return Err(ResearchFundingError::Closed);
        }
        // Spend so far: finished batches at their cost, unsent ones at
        // nothing, the rest (calls that may be out) at their worst case.
        let run_spent = sqlx::query_scalar!(
            r#"SELECT COALESCE(sum(CASE state WHEN 'finished' THEN cost_micros
                                              WHEN 'unsent' THEN 0
                                              ELSE max_cost_micros END), 0)::BIGINT AS "spent!"
               FROM research_batch WHERE run_id = $1"#,
            run_id,
        )
        .fetch_one(&mut *tx)
        .await?;
        // The team's runs opened today (UTC), routines included.
        let day_spent = sqlx::query_scalar!(
            r#"SELECT COALESCE(sum(CASE b.state WHEN 'finished' THEN b.cost_micros
                                                WHEN 'unsent' THEN 0
                                                ELSE b.max_cost_micros END), 0)::BIGINT AS "spent!"
               FROM research_run r JOIN research_batch b ON b.run_id = r.run_id
               WHERE r.team_id = $1
                 AND r.opened_at >= date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'"#,
            run.team_id,
        )
        .fetch_one(&mut *tx)
        .await?;
        let run_spent = nonnegative(run_spent)?;
        if run_spent.saturating_add(max_cost_micros) > limits.run_micros {
            return Err(ResearchFundingError::RunLimit);
        }
        if nonnegative(day_spent)?.saturating_add(max_cost_micros) > limits.team_day_micros {
            return Err(ResearchFundingError::DayLimit);
        }
        // The run's open message, or a new one once it holds as many
        // attempts as one message may.
        let open = sqlx::query!(
            r#"SELECT m.message_id, m.ordinal,
                      (SELECT count(*) FROM research_batch b WHERE b.message_id = m.message_id) AS "batches!"
               FROM research_message m
               WHERE m.run_id = $1 AND m.settled_at IS NULL
               ORDER BY m.ordinal DESC LIMIT 1"#,
            run_id,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let message_id = match open {
            Some(open)
                if usize::try_from(open.batches).map_err(|_| internal("batch count"))?
                    < MAX_MESSAGE_ATTEMPTS =>
            {
                open.message_id
            }
            open => {
                let ordinal = match open {
                    Some(full) => {
                        self.settle_message(&mut tx, full.message_id).await?;
                        full.ordinal + 1
                    }
                    None => sqlx::query_scalar!(
                        r#"SELECT COALESCE(max(ordinal) + 1, 0) AS "next!" FROM research_message WHERE run_id = $1"#,
                        run_id,
                    )
                    .fetch_one(&mut *tx)
                    .await?,
                };
                let message_id = Uuid::now_v7();
                sqlx::query!(
                    "INSERT INTO research_message (message_id, run_id, ordinal) VALUES ($1, $2, $3)",
                    message_id,
                    run_id,
                    ordinal,
                )
                .execute(&mut *tx)
                .await?;
                message_id
            }
        };
        let user = MacroUserIdStr::try_from(run.user_id.clone())
            .map_err(|_| internal("stored research run owner is not a user id"))?;
        let batch_id = Uuid::now_v7();
        let receipt = self
            .platform
            .amalgament_reserve_ai_attempt(
                user.as_ref(),
                message_id,
                batch_id,
                max_cost_micros,
                RESEARCH_TOKENS,
                Some(RESEARCH_MODEL),
                false,
            )
            .await
            .map_err(|error| match error {
                AuthServiceClientError::PaymentRequired { details } => {
                    if details.contains("ai_limit_reached") {
                        ResearchFundingError::SpendLimitReached
                    } else {
                        ResearchFundingError::OutOfCredit
                    }
                }
                AuthServiceClientError::NotFound | AuthServiceClientError::Forbidden => {
                    ResearchFundingError::NotBillable
                }
                other => platform(other),
            })?;
        let (organization_id, reservation_id, amount_minor, staff) = match receipt {
            AiAttemptReceipt::Held(hold) => {
                if hold.reservation_id.is_nil()
                    || hold.organization_id.is_nil()
                    || hold.amount_minor == 0
                {
                    return Err(internal("the platform answered an empty hold"));
                }
                (
                    hold.organization_id,
                    hold.reservation_id,
                    hold.amount_minor,
                    None,
                )
            }
            // Never run unbilled on the platform's answer alone: confirm the
            // person is listed staff and hold the batch against their cap.
            AiAttemptReceipt::Unbilled { organization_id } => {
                let budget = self
                    .platform
                    .amalgament_staff_budget(user.as_ref())
                    .await
                    .map_err(platform)?
                    .ok_or(ResearchFundingError::NotBillable)?;
                let held = StaffHold {
                    platform_user_id: budget.platform_user_id,
                    day: Utc::now().date_naive(),
                };
                if !hold_staff_cost(&mut tx, held, max_cost_micros, budget.daily_cap_micros)
                    .await
                    .map_err(|error| internal_report(error.to_string()))?
                {
                    tracing::warn!(%run_id, "listed staff reached their daily cost cap; research refused");
                    return Err(ResearchFundingError::OutOfCredit);
                }
                (organization_id, Uuid::now_v7(), 0, Some(held))
            }
        };
        sqlx::query!(
            r#"INSERT INTO research_batch
               (batch_id, message_id, run_id, calls, organization_id, reservation_id,
                amount_minor, max_cost_micros, state, staff_platform_user_id, staff_day)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)"#,
            batch_id,
            message_id,
            run_id,
            i32::try_from(calls).map_err(|_| internal("too many calls in one batch"))?,
            organization_id,
            reservation_id,
            db_integer(amount_minor)?,
            db_integer(max_cost_micros)?,
            // A staff batch holds nothing on the platform to arm.
            if staff.is_some() { "armed" } else { "held" },
            staff.map(|held| held.platform_user_id),
            staff.map(|held| held.day),
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        if staff.is_none() {
            // Arm before any call goes out. An unarmed batch is released at
            // settlement, so a failure here sends nothing and charges nothing.
            self.platform
                .amalgament_arm_ai_attempt(
                    user.as_ref(),
                    organization_id,
                    message_id,
                    batch_id,
                    reservation_id,
                )
                .await
                .map_err(|error| match error {
                    AuthServiceClientError::NotFound => ResearchFundingError::NotBillable,
                    other => platform(other),
                })?;
            sqlx::query!(
                "UPDATE research_batch SET state = 'armed' WHERE batch_id = $1 AND state = 'held'",
                batch_id,
            )
            .execute(&self.pool)
            .await?;
        }
        Ok(ResearchBatch { batch_id })
    }

    #[tracing::instrument(name = "research.finish", err, skip(self), fields(batch_id = %batch.batch_id))]
    async fn finish(
        &self,
        batch: ResearchBatch,
        outcome: BatchOutcome,
    ) -> Result<(), ResearchFundingError> {
        let stored = self.batch(batch.batch_id).await?;
        // Only an armed batch's calls may have gone out; anything else is
        // already final (a replay changes nothing).
        if stored.state != "armed" {
            return Ok(());
        }
        let calls = u32::try_from(stored.calls).map_err(|_| internal("batch calls"))?;
        let (state, cost) = match outcome {
            BatchOutcome::Reported(reported) => (
                "finished",
                Some(
                    batch_cost_micros(reported, calls)
                        .ok_or_else(|| internal("research cost overflow"))?,
                ),
            ),
            BatchOutcome::Unknown => ("unknown", None),
            BatchOutcome::Unsent => ("unsent", None),
        };
        let updated = sqlx::query!(
            r#"UPDATE research_batch SET state = $2, cost_micros = $3
               WHERE batch_id = $1 AND state = 'armed'"#,
            batch.batch_id,
            state,
            cost.map(db_integer).transpose()?,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        if let (1, Some(cost)) = (updated, cost) {
            self.trim(&stored, cost).await;
        }
        Ok(())
    }

    #[tracing::instrument(name = "research.settle", err, skip(self), fields(charged_minor = tracing::field::Empty))]
    async fn settle(&self, run_id: Uuid) -> Result<u64, ResearchFundingError> {
        let mut tx = self.pool.begin().await?;
        let team_id =
            sqlx::query_scalar!("SELECT team_id FROM research_run WHERE run_id = $1", run_id,)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| internal("no such research run"))?;
        lock_team(&mut tx, team_id).await?;
        let run = sqlx::query!(
            "SELECT settled_at, charged_minor FROM research_run WHERE run_id = $1",
            run_id,
        )
        .fetch_one(&mut *tx)
        .await?;
        if run.settled_at.is_some() {
            let charged = nonnegative(run.charged_minor.unwrap_or(0))?;
            tx.commit().await?;
            return Ok(charged);
        }
        sqlx::query!(
            "UPDATE research_run SET closed_at = COALESCE(closed_at, now()) WHERE run_id = $1",
            run_id,
        )
        .execute(&mut *tx)
        .await?;
        let open = sqlx::query_scalar!(
            "SELECT message_id FROM research_message WHERE run_id = $1 AND settled_at IS NULL ORDER BY ordinal",
            run_id,
        )
        .fetch_all(&mut *tx)
        .await?;
        for message_id in open {
            self.settle_message(&mut tx, message_id).await?;
        }
        let charged = sqlx::query_scalar!(
            r#"SELECT COALESCE(sum(charged_minor), 0)::BIGINT AS "charged!" FROM research_message WHERE run_id = $1"#,
            run_id,
        )
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query!(
            "UPDATE research_run SET settled_at = now(), charged_minor = $2 WHERE run_id = $1 AND settled_at IS NULL",
            run_id,
            charged,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        let charged = nonnegative(charged)?;
        tracing::Span::current().record("charged_minor", charged);
        Ok(charged)
    }

    async fn spent(&self, run_id: Uuid) -> Result<u64, ResearchFundingError> {
        let spent = sqlx::query_scalar!(
            r#"SELECT COALESCE(sum(CASE state WHEN 'finished' THEN cost_micros
                                              WHEN 'unsent' THEN 0
                                              ELSE max_cost_micros END), 0)::BIGINT AS "spent!"
               FROM research_batch WHERE run_id = $1"#,
            run_id,
        )
        .fetch_one(&self.pool)
        .await?;
        nonnegative(spent).map_err(|error| internal_report(error.to_string()))
    }

    async fn charged(&self, run_ids: &[Uuid]) -> Result<HashMap<Uuid, u64>, ResearchFundingError> {
        let rows = sqlx::query!(
            r#"SELECT run_id, charged_minor AS "charged_minor!"
               FROM research_run
               WHERE run_id = ANY($1) AND settled_at IS NOT NULL AND charged_minor IS NOT NULL"#,
            run_ids,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                nonnegative(row.charged_minor)
                    .map(|charged| (row.run_id, charged))
                    .map_err(|error| internal_report(error.to_string()))
            })
            .collect()
    }

    async fn charged_since(
        &self,
        team_id: Uuid,
        since: DateTime<Utc>,
    ) -> Result<u64, ResearchFundingError> {
        let charged = sqlx::query_scalar!(
            r#"SELECT COALESCE(sum(charged_minor), 0)::BIGINT AS "charged!"
               FROM research_run WHERE team_id = $1 AND opened_at >= $2"#,
            team_id,
            since,
        )
        .fetch_one(&self.pool)
        .await?;
        nonnegative(charged).map_err(|error| internal_report(error.to_string()))
    }
}

/// Each research attempt, as settlement and trims name it.
fn research_attempt() -> SettleAiAttemptModel {
    SettleAiAttemptModel {
        model: RESEARCH_MODEL.to_owned(),
        chat: false,
    }
}

/// Serialize a team's research holds and settlements.
async fn lock_team(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    team_id: Uuid,
) -> Result<(), ResearchFundingError> {
    sqlx::query!(
        "SELECT pg_advisory_xact_lock(hashtextextended($1::text, $2))",
        team_id.to_string(),
        TEAM_RESEARCH_LOCK,
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn internal(message: &'static str) -> ResearchFundingError {
    ResearchFundingError::Internal(rootcause::report!("{message}"))
}

fn internal_report(message: String) -> ResearchFundingError {
    ResearchFundingError::Internal(rootcause::report!("{message}"))
}

fn platform(error: AuthServiceClientError) -> ResearchFundingError {
    ResearchFundingError::Internal(rootcause::report!(error).into_dynamic())
}

impl From<sqlx::Error> for ResearchFundingError {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(rootcause::report!(error).into_dynamic())
    }
}

impl From<ai_usage::domain::financial::FinancialError> for ResearchFundingError {
    fn from(error: ai_usage::domain::financial::FinancialError) -> Self {
        Self::Internal(rootcause::report!("{error}"))
    }
}
