//! Sandbox time on the platform's prepaid holds: each stretch is a platform
//! message, each slice an attempt of it, held, armed and settled through the
//! same authentication service calls AI attempts use. See
//! [`crate::domain::sandbox_time`] for the model.

use std::{collections::BTreeMap, sync::Arc};

use ai_usage::domain::financial::FinancialError;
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
    StaffHold, db_integer, hold_staff_cost, nonnegative, refused_as_busy, settle_staff_cost,
};
use crate::domain::financial::MAX_MESSAGE_ATTEMPTS;
use crate::domain::sandbox_time::{
    SANDBOX_TIME_MODEL, SANDBOX_TIME_TOKENS, SandboxFundingError, SessionActivity, StopReason,
    StretchRecord, cost_micros, cover,
};

#[cfg(test)]
mod test;

/// The advisory-lock class of a stretch. AI uses 8401 (attempt) and 8402
/// (run); a stretch's run id is its own message, so it takes its own class.
const STRETCH_LOCK: i64 = 8403;

/// A new stretch and its first slice.
#[derive(Debug, Clone)]
pub struct NewStretch<'a> {
    /// The stretch's run id, minted by the caller (UUIDv7).
    pub run_id: Uuid,
    /// The session whose sandbox runs.
    pub session_id: Uuid,
    /// The session owner, whose organization pays.
    pub user: &'a MacroUserIdStr<'static>,
    /// What one minute of the sandbox costs us, in nano-dollars.
    pub minute_cost_nanos: u64,
    /// The first slice, in minutes.
    pub slice_minutes: u64,
    /// When it opened.
    pub at: DateTime<Utc>,
}

/// One held slice, between its insert and its arm.
struct HeldSlice {
    slice_id: Uuid,
    organization_id: Uuid,
    reservation_id: Uuid,
    staff: bool,
    /// What the slice's minutes cost us: its exact bound.
    max_cost_micros: u64,
}

/// Sandbox stretches and their slices in MacroDB, funded on the platform.
pub struct PgSandboxFunding {
    pool: PgPool,
    platform: Arc<AuthServiceClient>,
}

impl PgSandboxFunding {
    /// Construct only in a host that can reach the authenticated platform bridge.
    pub fn new(pool: PgPool, platform: Arc<AuthServiceClient>) -> Self {
        Self { pool, platform }
    }

    /// Open a stretch and hold its first slice. A refusal stores nothing.
    #[tracing::instrument(
        name = "sandbox_time.open",
        err,
        skip_all,
        fields(run_id = %stretch.run_id, session_id = %stretch.session_id)
    )]
    pub async fn open(&self, stretch: NewStretch<'_>) -> Result<(), SandboxFundingError> {
        let mut tx = self.pool.begin().await?;
        lock_stretch(&mut tx, stretch.run_id).await?;
        sqlx::query!(
            r#"INSERT INTO sandbox_time_stretch
               (run_id, session_id, user_id, minute_cost_nanos, opened_at, last_alive_at)
               VALUES ($1, $2, $3, $4, $5, $5)"#,
            stretch.run_id,
            stretch.session_id,
            stretch.user.as_ref(),
            db_integer(stretch.minute_cost_nanos)?,
            stretch.at,
        )
        .execute(&mut *tx)
        .await?;
        let held = self
            .hold_slice(
                &mut tx,
                stretch.run_id,
                stretch.user,
                stretch.minute_cost_nanos,
                stretch.slice_minutes,
                0,
            )
            .await?;
        tx.commit().await?;
        if let Err(error) = self.arm(stretch.run_id, stretch.user, held).await {
            // The first hold could not be armed, so nothing may start. Close
            // the stretch at no charge; settling it releases the hold. A
            // failure here leaves it for the reconcile job.
            let closed = async {
                self.stop(stretch.run_id, stretch.at, StopReason::Failed, 0)
                    .await?;
                self.settle(stretch.run_id).await
            };
            if let Err(close_error) = closed.await {
                tracing::warn!(error = ?close_error, run_id = %stretch.run_id, "unarmed sandbox stretch left for reconcile");
            }
            return Err(error);
        }
        Ok(())
    }

    /// Hold one more slice of a running stretch.
    #[tracing::instrument(name = "sandbox_time.extend", err, skip(self))]
    pub async fn extend(
        &self,
        run_id: Uuid,
        slice_minutes: u64,
    ) -> Result<(), SandboxFundingError> {
        let mut tx = self.pool.begin().await?;
        lock_stretch(&mut tx, run_id).await?;
        let stretch = sqlx::query!(
            r#"SELECT s.user_id, s.minute_cost_nanos, s.stopped_at IS NOT NULL AS "stopped!",
                      (SELECT count(*) FROM sandbox_time_slice l WHERE l.run_id = s.run_id) AS "slices!"
               FROM sandbox_time_stretch s WHERE s.run_id = $1"#,
            run_id,
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| internal("no such sandbox stretch"))?;
        if stretch.stopped {
            return Err(SandboxFundingError::Stopped);
        }
        let ordinal = usize::try_from(stretch.slices).map_err(|_| internal("slice count"))?;
        if ordinal >= MAX_MESSAGE_ATTEMPTS {
            return Err(SandboxFundingError::StretchFull);
        }
        let user = MacroUserIdStr::try_from(stretch.user_id)
            .map_err(|_| internal("stored stretch owner is not a user id"))?;
        let held = self
            .hold_slice(
                &mut tx,
                run_id,
                &user,
                nonnegative(stretch.minute_cost_nanos)?,
                slice_minutes,
                ordinal,
            )
            .await?;
        tx.commit().await?;
        self.arm(run_id, &user, held).await
    }

    /// Record that the provider was asked to start the stretch's sandbox at
    /// `at`, and which instance it is. The first start is kept.
    pub async fn started(
        &self,
        run_id: Uuid,
        instance_id: &str,
        at: DateTime<Utc>,
    ) -> Result<(), SandboxFundingError> {
        sqlx::query!(
            r#"UPDATE sandbox_time_stretch
               SET started_at = COALESCE(started_at, $3), instance_id = $2,
                   last_alive_at = GREATEST(last_alive_at, $3)
               WHERE run_id = $1 AND stopped_at IS NULL"#,
            run_id,
            instance_id,
            at,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Record that these running stretches were seen alive at `at`.
    pub async fn alive(
        &self,
        run_ids: &[Uuid],
        at: DateTime<Utc>,
    ) -> Result<(), SandboxFundingError> {
        if run_ids.is_empty() {
            return Ok(());
        }
        sqlx::query!(
            r#"UPDATE sandbox_time_stretch SET last_alive_at = GREATEST(last_alive_at, $2)
               WHERE run_id = ANY($1) AND stopped_at IS NULL"#,
            run_ids,
            at,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Record a stretch's stop and the minutes the provider billed for it.
    /// The first stop wins; a replay changes nothing. Settle separately.
    #[tracing::instrument(name = "sandbox_time.stop", err, skip(self))]
    pub async fn stop(
        &self,
        run_id: Uuid,
        at: DateTime<Utc>,
        reason: StopReason,
        billed_minutes: u64,
    ) -> Result<(), SandboxFundingError> {
        let reason: &'static str = reason.into();
        let mut tx = self.pool.begin().await?;
        lock_stretch(&mut tx, run_id).await?;
        sqlx::query!(
            r#"UPDATE sandbox_time_stretch
               SET stopped_at = $2, stop_reason = $3, billed_minutes = $4
               WHERE run_id = $1 AND stopped_at IS NULL"#,
            run_id,
            at,
            reason,
            db_integer(billed_minutes)?,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Settle a stopped stretch once: charge the billed minutes its armed
    /// slices cover, release any slice that was never armed, and record the
    /// charge. A replay answers the first charge; the platform deduplicates a
    /// settlement whose acknowledgement was lost.
    #[tracing::instrument(name = "sandbox_time.settle", err, skip(self), fields(charged_minor = tracing::field::Empty))]
    pub async fn settle(&self, run_id: Uuid) -> Result<u64, SandboxFundingError> {
        let mut tx = self.pool.begin().await?;
        lock_stretch(&mut tx, run_id).await?;
        let stretch = sqlx::query!(
            r#"SELECT minute_cost_nanos, stopped_at, billed_minutes, settled_at, charged_minor
               FROM sandbox_time_stretch WHERE run_id = $1"#,
            run_id,
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| internal("no such sandbox stretch"))?;
        if stretch.settled_at.is_some() {
            let charged = nonnegative(stretch.charged_minor.unwrap_or(0))?;
            tx.commit().await?;
            return Ok(charged);
        }
        let (Some(_), Some(billed)) = (stretch.stopped_at, stretch.billed_minutes) else {
            return Err(internal("a running stretch cannot be settled"));
        };
        let billed = nonnegative(billed)?;
        let minute_cost_nanos = nonnegative(stretch.minute_cost_nanos)?;
        let slices = sqlx::query!(
            r#"SELECT slice_id, minutes, organization_id, reservation_id, max_provider_cost_micros,
                      staff_platform_user_id, staff_day, armed
               FROM sandbox_time_slice WHERE run_id = $1 ORDER BY ordinal"#,
            run_id,
        )
        .fetch_all(&mut *tx)
        .await?;

        // An unarmed hold never covered time: give it back. The platform
        // answers a hold that already expired as a conflict, which is the
        // same outcome.
        let mut armed = Vec::with_capacity(slices.len());
        for slice in slices {
            if slice.armed {
                armed.push(slice);
                continue;
            }
            match self
                .platform
                .amalgament_release_ai_attempt(
                    slice.organization_id,
                    run_id,
                    slice.slice_id,
                    slice.reservation_id,
                )
                .await
            {
                Ok(_)
                | Err(AuthServiceClientError::Conflict | AuthServiceClientError::NotFound) => {}
                Err(other) => return Err(platform(other)),
            }
        }

        let minutes: Vec<u64> = armed
            .iter()
            .map(|slice| nonnegative(slice.minutes))
            .collect::<Result<_, _>>()?;
        let covered = cover(billed, &minutes);
        let funded: u64 = minutes.iter().sum();
        if billed > funded {
            // The sandbox ran past what was held: a missed stop or a slow
            // stop. The customer pays only what was held; the rest is ours.
            tracing::warn!(
                alert = "sandbox_time_written_off",
                %run_id,
                billed_minutes = billed,
                funded_minutes = funded,
                "sandbox ran past its held time; the excess is not charged"
            );
        }

        let mut groups = BTreeMap::<Uuid, (Vec<Uuid>, u64)>::new();
        for (slice, used) in armed.iter().zip(covered) {
            match StaffHold::of(slice.staff_platform_user_id, slice.staff_day)? {
                // Listed staff: never charged; their real cost replaces what
                // the slice held against their daily cap.
                Some(staff) => {
                    let cost = cost_micros(used, minute_cost_nanos)
                        .ok_or_else(|| internal("sandbox cost overflow"))?;
                    settle_staff_cost(
                        &mut tx,
                        staff,
                        nonnegative(slice.max_provider_cost_micros)?,
                        cost,
                    )
                    .await?;
                }
                None => {
                    let group = groups.entry(slice.organization_id).or_default();
                    group.0.push(slice.reservation_id);
                    group.1 += used;
                }
            }
        }

        let mut charged_minor = 0_u64;
        for (organization_id, (reservation_ids, used)) in groups {
            let attempts = vec![
                SettleAiAttemptModel {
                    model: SANDBOX_TIME_MODEL.to_owned(),
                    chat: false,
                };
                reservation_ids.len()
            ];
            let line = SettleAiMessageLine {
                tier: SettleAiMessageTier::Premium,
                input_tokens: 0,
                cached_input_tokens: 0,
                output_tokens: 0,
                provider_cost_micros: cost_micros(used, minute_cost_nanos)
                    .ok_or_else(|| internal("sandbox cost overflow"))?,
            };
            let charged = self
                .platform
                .amalgament_settle_ai_message(
                    organization_id,
                    run_id,
                    &reservation_ids,
                    line,
                    &attempts,
                )
                .await
                .map_err(platform)?
                .charged_minor;
            charged_minor = charged_minor
                .checked_add(charged)
                .ok_or_else(|| internal("sandbox charge overflow"))?;
        }

        sqlx::query!(
            r#"UPDATE sandbox_time_stretch SET settled_at = now(), charged_minor = $2
               WHERE run_id = $1 AND settled_at IS NULL"#,
            run_id,
            db_integer(charged_minor)?,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        tracing::Span::current().record("charged_minor", charged_minor);
        Ok(charged_minor)
    }

    /// Unsettled stretches the reconcile job should look at: stopped ones
    /// whose settlement has not happened, and running ones no harness has
    /// seen since `alive_before`. Oldest heartbeat first, at most `limit`.
    pub async fn unsettled(
        &self,
        alive_before: DateTime<Utc>,
        limit: u16,
    ) -> Result<Vec<StretchRecord>, SandboxFundingError> {
        let rows = sqlx::query!(
            r#"SELECT s.run_id, s.session_id, s.instance_id, s.started_at, s.last_alive_at,
                      s.stopped_at, s.billed_minutes,
                      COALESCE((SELECT sum(l.minutes) FROM sandbox_time_slice l
                                WHERE l.run_id = s.run_id AND l.armed), 0)::BIGINT AS "funded!"
               FROM sandbox_time_stretch s
               WHERE s.settled_at IS NULL
                 AND (s.stopped_at IS NOT NULL OR s.last_alive_at < $1)
               ORDER BY s.last_alive_at LIMIT $2"#,
            alive_before,
            i64::from(limit),
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok::<_, SandboxFundingError>(StretchRecord {
                    run_id: row.run_id,
                    session_id: row.session_id,
                    instance_id: row.instance_id,
                    started_at: row.started_at,
                    last_alive_at: row.last_alive_at,
                    stopped_at: row.stopped_at,
                    billed_minutes: row.billed_minutes.map(nonnegative).transpose()?,
                    funded_minutes: nonnegative(row.funded)?,
                })
            })
            .collect()
    }

    /// The running stretch of `session_id`, if one is open.
    pub async fn open_stretch(
        &self,
        session_id: Uuid,
    ) -> Result<Option<StretchRecord>, SandboxFundingError> {
        let row = sqlx::query!(
            r#"SELECT s.run_id, s.session_id, s.instance_id, s.started_at, s.last_alive_at,
                      s.stopped_at, s.billed_minutes,
                      COALESCE((SELECT sum(l.minutes) FROM sandbox_time_slice l
                                WHERE l.run_id = s.run_id AND l.armed), 0)::BIGINT AS "funded!"
               FROM sandbox_time_stretch s
               WHERE s.session_id = $1 AND s.stopped_at IS NULL"#,
            session_id,
        )
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            Ok::<_, SandboxFundingError>(StretchRecord {
                run_id: row.run_id,
                session_id: row.session_id,
                instance_id: row.instance_id,
                started_at: row.started_at,
                last_alive_at: row.last_alive_at,
                stopped_at: row.stopped_at,
                billed_minutes: row.billed_minutes.map(nonnegative).transpose()?,
                funded_minutes: nonnegative(row.funded)?,
            })
        })
        .transpose()
    }

    /// Record whether the stretch's work was saved back when it stopped.
    pub async fn record_work(&self, run_id: Uuid, saved: bool) -> Result<(), SandboxFundingError> {
        sqlx::query!(
            "UPDATE sandbox_time_stretch SET work_saved = $2 WHERE run_id = $1",
            run_id,
            saved,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The latest stretch of each of `session_ids` that has one.
    pub async fn session_activity(
        &self,
        session_ids: &[Uuid],
    ) -> Result<Vec<SessionActivity>, SandboxFundingError> {
        if session_ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query!(
            r#"SELECT DISTINCT ON (session_id)
                      session_id, stopped_at IS NULL AS "open!",
                      COALESCE(stopped_at, last_alive_at) AS "last_active!", work_saved
               FROM sandbox_time_stretch
               WHERE session_id = ANY($1)
               ORDER BY session_id, opened_at DESC"#,
            session_ids,
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| SessionActivity {
                session_id: row.session_id,
                open: row.open,
                last_active: row.last_active,
                work_saved: row.work_saved,
            })
            .collect())
    }

    /// Reserve one slice on the platform (or, for listed staff, against their
    /// daily cap) and store it, inside the caller's locked transaction.
    async fn hold_slice(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        run_id: Uuid,
        user: &MacroUserIdStr<'static>,
        minute_cost_nanos: u64,
        slice_minutes: u64,
        ordinal: usize,
    ) -> Result<HeldSlice, SandboxFundingError> {
        let slice_id = Uuid::now_v7();
        let max_cost = cost_micros(slice_minutes, minute_cost_nanos)
            .filter(|cost| *cost > 0)
            .ok_or_else(|| internal("a slice must cost something"))?;
        let receipt = self
            .platform
            .amalgament_reserve_ai_attempt(
                user.as_ref(),
                run_id,
                slice_id,
                max_cost,
                SANDBOX_TIME_TOKENS,
                None,
                false,
            )
            .await
            .map_err(|error| match error {
                // An organization that never bought credit has its most
                // calls in flight: not out of credit, so not a stop. Failed
                // closed as unavailable, which the meter tries again while
                // held time is left (and a first slice refuses the start).
                AuthServiceClientError::PaymentRequired { details }
                    if refused_as_busy(&details) =>
                {
                    internal(
                        "the organization has its most calls in flight; sandbox time not held yet",
                    )
                }
                // No credit, a spending limit, a former member, or the
                // message's attempt limit: refusals the owner can act on.
                AuthServiceClientError::NotFound
                | AuthServiceClientError::Forbidden
                | AuthServiceClientError::PaymentRequired { .. }
                | AuthServiceClientError::Unprocessable { .. } => SandboxFundingError::OutOfCredit,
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
            // person is listed staff and hold the slice against their cap,
            // as an AI attempt is.
            AiAttemptReceipt::Unbilled { organization_id } => {
                let budget = self
                    .platform
                    .amalgament_staff_budget(user.as_ref())
                    .await
                    .map_err(platform)?
                    .ok_or(SandboxFundingError::OutOfCredit)?;
                let held = StaffHold {
                    platform_user_id: budget.platform_user_id,
                    day: Utc::now().date_naive(),
                };
                if !hold_staff_cost(tx, held, max_cost, budget.daily_cap_micros).await? {
                    tracing::warn!(%run_id, "listed staff reached their daily cost cap; sandbox time refused");
                    return Err(SandboxFundingError::OutOfCredit);
                }
                (organization_id, Uuid::now_v7(), 0, Some(held))
            }
        };
        sqlx::query!(
            r#"INSERT INTO sandbox_time_slice
               (slice_id, run_id, ordinal, minutes, organization_id, reservation_id,
                amount_minor, max_provider_cost_micros, staff_platform_user_id, staff_day, armed)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)"#,
            slice_id,
            run_id,
            i32::try_from(ordinal).map_err(|_| internal("slice ordinal"))?,
            db_integer(slice_minutes)?,
            organization_id,
            reservation_id,
            db_integer(amount_minor)?,
            db_integer(max_cost)?,
            staff.map(|held| held.platform_user_id),
            staff.map(|held| held.day),
            // A staff slice holds nothing on the platform to arm.
            staff.is_some(),
        )
        .execute(&mut **tx)
        .await?;
        Ok(HeldSlice {
            slice_id,
            organization_id,
            reservation_id,
            staff: staff.is_some(),
            max_cost_micros: max_cost,
        })
    }

    /// Arm a stored platform hold so it outlives its provisional five
    /// minutes. An unarmed slice stays stored and is released at settlement.
    async fn arm(
        &self,
        run_id: Uuid,
        user: &MacroUserIdStr<'static>,
        held: HeldSlice,
    ) -> Result<(), SandboxFundingError> {
        if held.staff {
            return Ok(());
        }
        self.platform
            .amalgament_arm_ai_attempt(
                user.as_ref(),
                held.organization_id,
                run_id,
                held.slice_id,
                held.reservation_id,
            )
            .await
            .map_err(|error| match error {
                AuthServiceClientError::NotFound => SandboxFundingError::OutOfCredit,
                other => platform(other),
            })?;
        sqlx::query!(
            "UPDATE sandbox_time_slice SET armed = true WHERE slice_id = $1",
            held.slice_id,
        )
        .execute(&self.pool)
        .await?;
        self.trim_armed(run_id, &held).await;
        Ok(())
    }

    /// Trim an armed slice to its own line at once: its bound is exact (the
    /// cost of its minutes), so nothing is learned by waiting.
    ///
    /// Two things follow on the platform. A reserve is quoted as a standard
    /// message (the flat rate card, about 5 credits for a 10-minute slice
    /// that costs well under 1), and a trim prices the line by its model's
    /// tier (`sandbox/time` is premium: its cost floor), so the hold drops
    /// to what the time can cost. And a trimmed hold is no longer counted
    /// among an organization's calls in flight, so a running sandbox never
    /// takes the two call slots an organization that never bought credit
    /// has, leaving its AI calls refused busy.
    ///
    /// Best effort, as an AI attempt's trim is: a hold left untrimmed only
    /// holds more than it will be charged, and settlement charges the
    /// billed minutes either way.
    async fn trim_armed(&self, run_id: Uuid, held: &HeldSlice) {
        let model = SettleAiAttemptModel {
            model: SANDBOX_TIME_MODEL.to_owned(),
            chat: false,
        };
        let line = TrimAiAttemptUsage {
            input_tokens: 0,
            cached_input_tokens: 0,
            output_tokens: 0,
            provider_cost_micros: held.max_cost_micros,
        };
        match self
            .platform
            .amalgament_trim_ai_attempt(
                held.organization_id,
                run_id,
                held.slice_id,
                held.reservation_id,
                line,
                &model,
            )
            .await
        {
            Ok(trimmed) => tracing::info!(
                %run_id,
                slice_id = %held.slice_id,
                amount_minor = trimmed.amount_minor,
                lowered = trimmed.trimmed,
                "sandbox slice trimmed to its own line"
            ),
            Err(error) => tracing::warn!(
                %run_id,
                slice_id = %held.slice_id,
                error = ?error,
                "sandbox slice not trimmed; it holds its quote until settled"
            ),
        }
    }
}

/// Serialize every change to one stretch: a slice is never stored on a
/// stopped stretch, and settlement sees every slice.
async fn lock_stretch(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    run_id: Uuid,
) -> Result<(), SandboxFundingError> {
    sqlx::query!(
        "SELECT pg_advisory_xact_lock(hashtextextended($1::text, $2))",
        run_id.to_string(),
        STRETCH_LOCK,
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn internal(message: &'static str) -> SandboxFundingError {
    SandboxFundingError::Internal(rootcause::report!("{message}"))
}

fn platform(error: AuthServiceClientError) -> SandboxFundingError {
    SandboxFundingError::Internal(rootcause::report!(error).into_dynamic())
}

impl From<sqlx::Error> for SandboxFundingError {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(rootcause::report!(error).into_dynamic())
    }
}

impl From<FinancialError> for SandboxFundingError {
    fn from(error: FinancialError) -> Self {
        Self::Internal(rootcause::report!("{error}"))
    }
}
