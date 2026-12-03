//! Original platform payer and hold for each financially admitted provider attempt.

use std::{collections::BTreeMap, sync::Arc};

use ai_usage::domain::financial::{
    BeginInvocation, FinancialError, FinancialResult, FundingAuthorization, FundingAuthorizationId,
    FundingHandoff, InvocationId, InvocationRecord, InvocationState, ProviderModel, RateSnapshot,
    RunId, UsageEvidence,
};
use ai_usage::domain::financial_service::FinancialUsageRepo;
use ai_usage::domain::financial_service::validate_final_record;
use ai_usage::domain::ports::{FinancialFuture, InvocationFunding};
use ai_usage::outbound::PgFinancialUsageRepo;
use authentication_service_client::{
    AuthServiceClient,
    amalgament_credits::{
        AiAttemptReceipt, SettleAiAttemptModel, SettleAiMessageLine, SettleAiMessageTier,
        StaffBudget, TrimAiAttemptUsage,
    },
    error::AuthServiceClientError,
};
use macro_uuid::Uuid;
use sqlx::PgPool;

use crate::domain::financial::{MAX_MESSAGE_ATTEMPTS, PlatformAttemptBudget};

#[cfg(test)]
mod test;

/// Holds on the platform ledger; the journal owns provider evidence and later settlement.
pub struct PgPlatformFunding {
    pool: PgPool,
    journal: PgFinancialUsageRepo,
    platform: Arc<AuthServiceClient>,
}

impl PgPlatformFunding {
    /// Construct only in a host that can reach the authenticated platform bridge.
    pub fn new(pool: PgPool, platform: Arc<AuthServiceClient>) -> Self {
        Self {
            journal: PgFinancialUsageRepo::new(pool.clone()),
            pool,
            platform,
        }
    }

    /// Close a run after its owner has stopped creating provider attempts.
    /// Settlement recovery scans this durable marker; a replay changes nothing.
    pub async fn close_run(&self, run_id: RunId) -> FinancialResult<bool> {
        let mut tx = self.pool.begin().await?;
        sqlx::query!(
            "SELECT pg_advisory_xact_lock(hashtextextended($1::text, 8402))",
            run_id.as_uuid().to_string(),
        )
        .execute(&mut *tx)
        .await?;
        let inserted = sqlx::query!(
            "INSERT INTO ai_platform_run_completion (run_id) VALUES ($1) ON CONFLICT DO NOTHING",
            run_id.as_uuid(),
        )
        .execute(&mut *tx)
        .await?
        .rows_affected()
            == 1;
        tx.commit().await?;
        Ok(inserted)
    }

    /// Whether a host has closed `run_id`.
    pub async fn is_closed(&self, run_id: RunId) -> FinancialResult<bool> {
        let mut connection = self.pool.acquire().await?;
        run_closed(&mut connection, run_id).await
    }

    /// Record that a run is still working. The orphan scan skips a run whose
    /// lease is fresh, so a run waiting on a person or a long tool keeps its
    /// later attempts.
    pub async fn renew_run(&self, run_id: RunId) -> FinancialResult<()> {
        sqlx::query!(
            r#"INSERT INTO ai_platform_run_lease (run_id) VALUES ($1)
               ON CONFLICT (run_id) DO UPDATE SET renewed_at = now()"#,
            run_id.as_uuid(),
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Bounded scan for a restartable settlement worker.
    pub async fn pending_closed_runs(
        &self,
        after: Option<RunId>,
        limit: u16,
    ) -> FinancialResult<Vec<RunId>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let rows = sqlx::query_scalar!(
            "SELECT run_id FROM ai_platform_run_completion WHERE settled_at IS NULL AND ($1::uuid IS NULL OR run_id > $1) ORDER BY run_id LIMIT $2",
            after.map(RunId::as_uuid),
            i64::from(limit),
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(RunId::try_from).collect()
    }

    /// Find funding runs whose host disappeared before writing its completion
    /// marker. The chat host's 30-minute stream deadline leaves a second 30
    /// minutes before recovery fences further provider attempts.
    pub async fn pending_orphaned_runs(&self, limit: u16) -> FinancialResult<Vec<RunId>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let rows = sqlx::query_scalar!(
            r#"SELECT h.run_id FROM ai_platform_attempt_funding h
               WHERE h.settled_at IS NULL
                 AND NOT EXISTS (
                   SELECT 1 FROM ai_platform_run_completion c WHERE c.run_id = h.run_id
                 )
                 AND NOT EXISTS (
                   SELECT 1 FROM ai_platform_run_lease l
                   WHERE l.run_id = h.run_id AND l.renewed_at > now() - interval '30 minutes'
                 )
               GROUP BY h.run_id
               HAVING max(h.created_at) < now() - interval '1 hour'
               ORDER BY h.run_id LIMIT $1"#,
            i64::from(limit),
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(RunId::try_from).collect()
    }

    /// Settle a closed run once. Incomplete provider evidence stays pending for recovery.
    /// The platform deduplicates an acknowledgement lost after it charged the holds.
    pub async fn settle_closed_run(&self, run_id: RunId) -> FinancialResult<Option<u64>> {
        let mut tx = self.pool.begin().await?;
        sqlx::query!(
            "SELECT pg_advisory_xact_lock(hashtextextended($1::text, 8402))",
            run_id.as_uuid().to_string(),
        )
        .execute(&mut *tx)
        .await?;
        let completion = sqlx::query!(
            "SELECT settled_at, charged_minor FROM ai_platform_run_completion WHERE run_id = $1",
            run_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(FinancialError::InvocationNotFound)?;
        if completion.settled_at.is_some() {
            let charged = nonnegative(
                completion
                    .charged_minor
                    .ok_or(FinancialError::FundingDenied)?,
            )?;
            tx.commit().await?;
            return Ok(Some(charged));
        }
        let holds = sqlx::query!(
            r#"SELECT h.invocation_id, h.organization_id, h.reservation_id,
                      h.max_provider_cost_micros, h.max_tokens, h.amount_minor,
                      h.staff_platform_user_id, h.staff_day,
                      h.created_at < now() - $2::interval AS "overdue!",
                      r.invocation_id AS "released_id?"
               FROM ai_platform_attempt_funding h
               LEFT JOIN ai_platform_attempt_release r ON r.invocation_id = h.invocation_id
               WHERE h.run_id = $1 ORDER BY h.organization_id, h.invocation_id"#,
            run_id.as_uuid(),
            PENDING_DEADLINE,
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut groups = BTreeMap::<Uuid, RunGroup>::new();
        let mut invocation_ids = Vec::with_capacity(holds.len());
        let mut staff_costs = Vec::<(StaffHold, u64, u64)>::new();
        for hold in holds {
            if hold.released_id.is_some() {
                continue;
            }
            let id = InvocationId::try_from(hold.invocation_id)?;
            let staff = StaffHold::of(hold.staff_platform_user_id, hold.staff_day)?;
            let Some(record) = PgFinancialUsageRepo::get_in_transaction(&mut tx, id).await? else {
                let prepared = PgFinancialUsageRepo::prepared_in_transaction(&mut tx, id)
                    .await?
                    .ok_or(FinancialError::InvocationNotFound)?;
                if prepared.request.run_id != run_id || prepared.funding.is_some() {
                    return Err(FinancialError::FundingDenied);
                }
                if let Some(staff) = staff {
                    // Unbilled staff hold: nothing is held on the platform, so
                    // only its pending staff cost is freed, once, with the
                    // release record.
                    let released = sqlx::query!(
                        "INSERT INTO ai_platform_attempt_release (invocation_id, reservation_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
                        id.as_uuid(),
                        hold.reservation_id,
                    )
                    .execute(&mut *tx)
                    .await?
                    .rows_affected()
                        == 1;
                    if released {
                        settle_staff_cost(
                            &mut tx,
                            staff,
                            nonnegative(hold.max_provider_cost_micros)?,
                            0,
                        )
                        .await?;
                    }
                    continue;
                }
                self.platform
                    .amalgament_release_ai_attempt(
                        hold.organization_id,
                        run_id.as_uuid(),
                        id.as_uuid(),
                        hold.reservation_id,
                    )
                    .await
                    .map_err(|error| match error {
                        AuthServiceClientError::Conflict | AuthServiceClientError::NotFound => {
                            FinancialError::FundingDenied
                        }
                        other => {
                            FinancialError::Infrastructure(rootcause::report!(other).into_dynamic())
                        }
                    })?;
                sqlx::query!(
                    "INSERT INTO ai_platform_attempt_release (invocation_id, reservation_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
                    id.as_uuid(),
                    hold.reservation_id,
                )
                .execute(&mut *tx)
                .await?;
                continue;
            };
            if record.admission.request.run_id != run_id
                || record.admission.funding.id.as_uuid() != hold.reservation_id
            {
                return Err(FinancialError::FundingDenied);
            }
            let charge = match AttemptCharge::of(&record.state, hold.overdue)? {
                Some(charge) => charge,
                None => {
                    tracing::warn!(
                        run_id = %run_id.as_uuid(),
                        invocation_id = %id.as_uuid(),
                        "closed AI run waits for provider evidence"
                    );
                    return Ok(None);
                }
            };
            // Only finalized attempts have journal evidence to acknowledge.
            if !matches!(record.state, InvocationState::Pending) {
                invocation_ids.push(id);
            }
            if let Some(staff) = staff {
                // Unbilled staff attempt: never sent to the platform. Its real
                // cost (the reserved maximum when unknown, since it is ours to
                // pay) replaces its pending staff cost.
                let held = nonnegative(hold.max_provider_cost_micros)?;
                let cost = match charge {
                    AttemptCharge::Measured(usage) => measured_cost(&record, usage)?,
                    AttemptCharge::Zero => 0,
                    AttemptCharge::Maximum => worst_case_line(&record)?.provider_cost_micros,
                    AttemptCharge::WrittenOff => held,
                };
                staff_costs.push((staff, held, cost));
                continue;
            }
            let group = groups.entry(hold.organization_id).or_default();
            group.reservation_ids.push(hold.reservation_id);
            group.attempt_models.push(attempt_model(
                &record.admission.request.model,
                record.admission.request.feature,
            ));
            let usage = match charge {
                AttemptCharge::Measured(usage) => usage,
                AttemptCharge::Zero => {
                    group.attempts.push((hold.invocation_id, 0));
                    continue;
                }
                AttemptCharge::WrittenOff => {
                    group.attempts.push((hold.invocation_id, 0));
                    let written = sqlx::query!(
                        r#"INSERT INTO ai_platform_attempt_write_off
                           (invocation_id, run_id, organization_id,
                            forgone_provider_cost_micros, forgone_minor, reason)
                           VALUES ($1, $2, $3, $4, $5, 'pending_past_deadline')
                           ON CONFLICT (invocation_id) DO NOTHING"#,
                        hold.invocation_id,
                        run_id.as_uuid(),
                        hold.organization_id,
                        hold.max_provider_cost_micros,
                        hold.amount_minor,
                    )
                    .execute(&mut *tx)
                    .await?;
                    if written.rows_affected() > 0 {
                        tracing::warn!(
                            alert = "ai_attempt_written_off",
                            run_id = %run_id.as_uuid(),
                            invocation_id = %id.as_uuid(),
                            organization_id = %hold.organization_id,
                            forgone_provider_cost_micros = hold.max_provider_cost_micros,
                            forgone_minor = hold.amount_minor,
                            "AI attempt lost by us before provider evidence written off"
                        );
                    }
                    continue;
                }
                AttemptCharge::Maximum => {
                    // Its worst case, not its hold: a realistic hold can be
                    // far under what an unreported call may have billed.
                    let worst = worst_case_line(&record)?;
                    let cost = worst.provider_cost_micros;
                    group.attempts.push((hold.invocation_id, cost));
                    tracing::warn!(
                        run_id = %run_id.as_uuid(),
                        invocation_id = %id.as_uuid(),
                        "AI attempt without usage charged its worst case"
                    );
                    group.line.input_tokens = group
                        .line
                        .input_tokens
                        .checked_add(worst.input_tokens)
                        .and_then(|sum| sum.checked_add(worst.output_tokens))
                        .ok_or(FinancialError::ArithmeticOverflow)?;
                    group.line.provider_cost_micros = group
                        .line
                        .provider_cost_micros
                        .checked_add(cost)
                        .ok_or(FinancialError::ArithmeticOverflow)?;
                    continue;
                }
            };
            group.line.input_tokens = group
                .line
                .input_tokens
                .checked_add(usage.input())
                .and_then(|sum| sum.checked_add(usage.cache_write()))
                .ok_or(FinancialError::ArithmeticOverflow)?;
            group.line.cached_input_tokens = group
                .line
                .cached_input_tokens
                .checked_add(usage.cache_read())
                .ok_or(FinancialError::ArithmeticOverflow)?;
            group.line.output_tokens = group
                .line
                .output_tokens
                .checked_add(usage.output())
                .and_then(|sum| sum.checked_add(usage.reasoning()))
                .ok_or(FinancialError::ArithmeticOverflow)?;
            let cost = measured_cost(&record, usage)?;
            group.attempts.push((hold.invocation_id, cost));
            group.line.provider_cost_micros = group
                .line
                .provider_cost_micros
                .checked_add(cost)
                .ok_or(FinancialError::ArithmeticOverflow)?;
        }
        for (staff, held, cost) in staff_costs {
            settle_staff_cost(&mut tx, staff, held, cost).await?;
        }
        let mut charged_minor = 0_u64;
        let mut attempt_charges = Vec::<(Uuid, u64)>::new();
        for (organization_id, group) in groups {
            if group.reservation_ids.len() > MAX_MESSAGE_ATTEMPTS {
                return Err(FinancialError::FundingDenied);
            }
            let charged = self
                .platform
                .amalgament_settle_ai_message(
                    organization_id,
                    run_id.as_uuid(),
                    &group.reservation_ids,
                    group.line,
                    &group.attempt_models,
                )
                .await
                .map_err(|error| match error {
                    AuthServiceClientError::Conflict | AuthServiceClientError::NotFound => {
                        FinancialError::FundingDenied
                    }
                    other => {
                        FinancialError::Infrastructure(rootcause::report!(other).into_dynamic())
                    }
                })?
                .charged_minor;
            charged_minor = charged_minor
                .checked_add(charged)
                .ok_or(FinancialError::ArithmeticOverflow)?;
            attempt_charges.extend(apportion(charged, &group.attempts)?);
        }
        for id in invocation_ids {
            PgFinancialUsageRepo::acknowledge_funding_in_transaction(&mut tx, id).await?;
        }
        sqlx::query!(
            "UPDATE ai_platform_run_completion SET settled_at = now(), charged_minor = $2 WHERE run_id = $1 AND settled_at IS NULL",
            run_id.as_uuid(),
            db_integer(charged_minor)?,
        )
        .execute(&mut *tx)
        .await?;
        // Each hold records its share of its organization's charge, and every
        // other hold of the run (released, never admitted) records none, so
        // settled holds leave the orphan scan.
        for (invocation_id, charged) in attempt_charges {
            sqlx::query!(
                "UPDATE ai_platform_attempt_funding SET settled_at = now(), charged_minor = $2 WHERE invocation_id = $1 AND settled_at IS NULL",
                invocation_id,
                db_integer(charged)?,
            )
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query!(
            "UPDATE ai_platform_attempt_funding SET settled_at = now(), charged_minor = 0 WHERE run_id = $1 AND settled_at IS NULL",
            run_id.as_uuid(),
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(charged_minor))
    }

    async fn stored(&self, invocation_id: InvocationId) -> FinancialResult<Option<StoredHold>> {
        let mut connection = self.pool.acquire().await?;
        Self::stored_in(&mut connection, invocation_id).await
    }

    /// The stored hold, read on the caller's connection: a caller holding a
    /// transaction must not wait on the pool for a second one.
    async fn stored_in(
        connection: &mut sqlx::PgConnection,
        invocation_id: InvocationId,
    ) -> FinancialResult<Option<StoredHold>> {
        let row = sqlx::query!(
            r#"SELECT run_id, organization_id, reservation_id, amount_minor,
                      maximum_public_usage, max_provider_cost_micros, max_tokens,
                      trimmed_minor, staff_platform_user_id, staff_day
               FROM ai_platform_attempt_funding WHERE invocation_id = $1"#,
            invocation_id.as_uuid(),
        )
        .fetch_optional(connection)
        .await?;
        row.map(|row| {
            Ok(StoredHold {
                run_id: row.run_id,
                organization_id: row.organization_id,
                reservation_id: row.reservation_id,
                amount_minor: nonnegative(row.amount_minor)?,
                maximum_public_usage: nonnegative(row.maximum_public_usage)?,
                max_provider_cost_micros: nonnegative(row.max_provider_cost_micros)?,
                max_tokens: positive(row.max_tokens)?,
                trimmed_minor: row.trimmed_minor.map(nonnegative).transpose()?,
                staff: StaffHold::of(row.staff_platform_user_id, row.staff_day)?,
            })
        })
        .transpose()
    }

    /// Set a finished attempt's platform hold to what it can add to its
    /// message's price, now that its outcome is known. A run settles once,
    /// when it closes; without this every attempt of a long turn kept its
    /// worst-case hold until then, and a turn needing more attempts than the
    /// balance had room for at that worst case failed though it could pay.
    ///
    /// Every finished attempt is trimmed, so the platform never counts it as
    /// still in flight, with the line its settlement will charge: its
    /// measured usage, nothing for a provider error with no usage, or its
    /// held maximum when it may have billed unreported. Usage over the hold
    /// is sent all the same (`ai_hold_overrun` is logged first, so a trim
    /// that fails still leaves a record); a platform that cannot raise a hold
    /// refuses it, quietly.
    ///
    /// Best effort: a hold left high only keeps more of the balance held
    /// until settlement, never charges more, so a failure is logged and the
    /// run goes on. A replay is safe.
    async fn trim(&self, record: &InvocationRecord, hold: &StoredHold) {
        if hold.staff.is_some() {
            // An unbilled staff attempt holds nothing on the platform.
            return;
        }
        let request = &record.admission.request;
        let line = match AttemptCharge::of(&record.state, false) {
            Ok(Some(AttemptCharge::Measured(usage))) => trim_usage(record, usage),
            Ok(Some(AttemptCharge::Zero)) => Ok(TrimAiAttemptUsage {
                input_tokens: 0,
                cached_input_tokens: 0,
                output_tokens: 0,
                provider_cost_micros: 0,
            }),
            Ok(Some(AttemptCharge::Maximum)) => worst_case_line(record),
            // Still pending, or written off: nothing finished to trim.
            Ok(Some(AttemptCharge::WrittenOff) | None) => return,
            Err(error) => Err(error),
        };
        // Usage that cannot be measured is trimmed at the worst case, never
        // left untrimmed (an untrimmed hold counts as a call in flight).
        let line = match line.or_else(|error| {
            tracing::warn!(
                run_id = %request.run_id.as_uuid(),
                invocation_id = %request.invocation_id.as_uuid(),
                error = ?error,
                "AI attempt usage could not be measured for its hold trim; trimmed at its worst case"
            );
            worst_case_line(record)
        }) {
            Ok(line) => line,
            Err(error) => {
                tracing::error!(
                    run_id = %request.run_id.as_uuid(),
                    invocation_id = %request.invocation_id.as_uuid(),
                    error = ?error,
                    "AI attempt worst case could not be priced; its hold is not trimmed"
                );
                return;
            }
        };
        let over_hold = line.provider_cost_micros > hold.max_provider_cost_micros;
        if over_hold {
            // Before the trim, so a trim that fails still leaves the record.
            tracing::info!(
                alert = "ai_hold_overrun",
                run_id = %request.run_id.as_uuid(),
                invocation_id = %request.invocation_id.as_uuid(),
                model = %request.model.model(),
                held_tokens = hold.max_tokens,
                actual_tokens = line
                    .input_tokens
                    .saturating_add(line.cached_input_tokens)
                    .saturating_add(line.output_tokens),
                held_cost_micros = hold.max_provider_cost_micros,
                actual_cost_micros = line.provider_cost_micros,
                "ai_hold_overrun"
            );
        }
        let trimmed = match self
            .platform
            .amalgament_trim_ai_attempt(
                hold.organization_id,
                request.run_id.as_uuid(),
                request.invocation_id.as_uuid(),
                hold.reservation_id,
                line,
                &attempt_model(&request.model, request.feature),
            )
            .await
        {
            Ok(trimmed) => trimmed,
            // A platform that cannot raise a hold refuses a trim above it,
            // as expected: settlement still charges the usage.
            Err(error) if over_hold => {
                tracing::info!(
                    run_id = %request.run_id.as_uuid(),
                    invocation_id = %request.invocation_id.as_uuid(),
                    error = ?error,
                    "AI attempt hold was not raised to its usage; settlement charges it"
                );
                return;
            }
            Err(error) => {
                tracing::warn!(
                    run_id = %request.run_id.as_uuid(),
                    invocation_id = %request.invocation_id.as_uuid(),
                    error = ?error,
                    "AI attempt hold was not trimmed; it stays held until settlement"
                );
                return;
            }
        };
        if trimmed.amount_minor == 0 || trimmed.amount_minor >= hold.current_minor() {
            return;
        }
        let Ok(amount) = db_integer(trimmed.amount_minor) else {
            return;
        };
        // A record of what the platform now holds; the platform's hold is
        // what counts, and a failure here is repaired by the next replay.
        if let Err(error) = sqlx::query!(
            r#"UPDATE ai_platform_attempt_funding SET trimmed_minor = $2
               WHERE invocation_id = $1 AND settled_at IS NULL
                 AND COALESCE(trimmed_minor, amount_minor) > $2"#,
            request.invocation_id.as_uuid(),
            amount,
        )
        .execute(&self.pool)
        .await
        {
            tracing::warn!(
                invocation_id = %request.invocation_id.as_uuid(),
                error = ?error,
                "trimmed AI attempt hold was not recorded"
            );
        }
    }

    async fn arm(
        &self,
        request: &BeginInvocation,
        hold: &StoredHold,
        maximum_public_usage: u64,
        budget: PlatformAttemptBudget,
    ) -> FinancialResult<FundingAuthorization> {
        let funding = hold.authorize(request, maximum_public_usage, budget)?;
        if hold.staff.is_some() {
            // An unbilled staff attempt holds nothing on the platform to arm.
            return Ok(funding);
        }
        self.platform
            .amalgament_arm_ai_attempt(
                request.user.as_ref(),
                hold.organization_id,
                request.run_id.as_uuid(),
                request.invocation_id.as_uuid(),
                hold.reservation_id,
            )
            .await
            .map_err(|error| match error {
                AuthServiceClientError::NotFound => FinancialError::FundingDenied,
                other => FinancialError::Infrastructure(rootcause::report!(other).into_dynamic()),
            })?;
        Ok(funding)
    }
}

/// Who funds a new attempt: a platform hold, or listed staff's own daily cap.
enum Payer {
    Platform(authentication_service_client::amalgament_credits::ReservedAiAttempt),
    Staff {
        organization_id: Uuid,
        staff: StaffBudget,
    },
}

/// How long a closed run waits for an attempt's provider evidence before the
/// attempt is charged its reserved maximum. Longer than any host's stream
/// deadline, and the orphan scan's hour.
const PENDING_DEADLINE: sqlx::postgres::types::PgInterval = sqlx::postgres::types::PgInterval {
    months: 0,
    days: 0,
    microseconds: 60 * 60 * 1_000_000,
};

/// What one attempt of a closed run is charged, from its journal state.
///
/// - Priced: the measured usage at its pinned rate.
/// - A provider failure with no usage (an error response, which the provider
///   does not bill), or a policy exclusion: nothing; its hold is released.
/// - Interrupted, unknown or unpriceable usage: the hold's reserved maximum,
///   since the provider reported a call it may have billed up to it and
///   nothing smaller is known.
/// - Pending: wait, until [`PENDING_DEADLINE`] after its hold. Past it the
///   attempt was lost on our side (a crash or deploy) with no provider
///   evidence, so the customer is charged nothing and we write off the
///   reserved maximum in `ai_platform_attempt_write_off`.
enum AttemptCharge {
    Measured(ai_usage::domain::financial::TrustedTokenUsage),
    Zero,
    Maximum,
    /// Charged nothing; the reserved maximum is recorded as our loss.
    WrittenOff,
}

impl AttemptCharge {
    /// `None` while a pending attempt may still finish.
    fn of(state: &InvocationState, overdue: bool) -> FinancialResult<Option<Self>> {
        use ai_usage::domain::financial::ProviderOutcome;
        Ok(Some(match state {
            InvocationState::Priced { evidence, .. } => match evidence.usage {
                UsageEvidence::Reported(usage) => Self::Measured(usage),
                UsageEvidence::Missing(_) => return Err(FinancialError::InvalidTokenUsage),
            },
            InvocationState::Excluded { .. } => Self::Zero,
            InvocationState::Unresolved { evidence }
                if evidence.outcome == ProviderOutcome::Failed =>
            {
                Self::Zero
            }
            InvocationState::Unresolved { .. } | InvocationState::Unpriced { .. } => Self::Maximum,
            InvocationState::Pending if overdue => Self::WrittenOff,
            InvocationState::Pending => return Ok(None),
        }))
    }
}

struct RunGroup {
    reservation_ids: Vec<Uuid>,
    line: SettleAiMessageLine,
    /// Each attempt's invocation and provider cost, in micros, for
    /// apportioning the organization's charge.
    attempts: Vec<(Uuid, u64)>,
    /// Each attempt's recorded model and whether it served chat, from which
    /// the authentication service decides the message's price tier.
    attempt_models: Vec<SettleAiAttemptModel>,
}

/// The model id an attempt's usage is recorded under, the form the
/// standard-model list names: the bare Anthropic id for a direct call,
/// `openrouter/<OpenRouter id>` through OpenRouter, and `vercel/<Vercel id>`
/// through Vercel AI Gateway.
fn attempt_model(model: &ProviderModel, feature: ai_usage::AiFeature) -> SettleAiAttemptModel {
    let id = model.model();
    let id = match model.provider() {
        "openrouter" => format!("{}{id}", ai_usage::OPENROUTER_MODEL_PREFIX),
        "vercel" => format!("{}{id}", ai_usage::VERCEL_MODEL_PREFIX),
        _ => id.to_owned(),
    };
    SettleAiAttemptModel {
        model: id,
        chat: feature == ai_usage::AiFeature::Chat,
    }
}

/// Split `charged` across `attempts` in proportion to their provider cost,
/// rounding down and giving the remainder to the dearest, so the shares add
/// up to `charged` exactly.
fn apportion(charged: u64, attempts: &[(Uuid, u64)]) -> FinancialResult<Vec<(Uuid, u64)>> {
    let total: u128 = attempts.iter().map(|(_, cost)| u128::from(*cost)).sum();
    if total == 0 {
        let mut shares: Vec<(Uuid, u64)> = attempts.iter().map(|(id, _)| (*id, 0)).collect();
        if let Some(first) = shares.first_mut() {
            first.1 = charged;
        }
        return Ok(shares);
    }
    let mut shares = Vec::with_capacity(attempts.len());
    let mut given = 0_u64;
    for (id, cost) in attempts {
        let share = u64::try_from(u128::from(charged) * u128::from(*cost) / total)
            .map_err(|_| FinancialError::ArithmeticOverflow)?;
        given = given
            .checked_add(share)
            .ok_or(FinancialError::ArithmeticOverflow)?;
        shares.push((*id, share));
    }
    let remainder = charged
        .checked_sub(given)
        .ok_or(FinancialError::ArithmeticOverflow)?;
    if let Some(dearest) = attempts
        .iter()
        .enumerate()
        .max_by_key(|(_, (_, cost))| *cost)
        .map(|(index, _)| index)
    {
        shares[dearest].1 = shares[dearest]
            .1
            .checked_add(remainder)
            .ok_or(FinancialError::ArithmeticOverflow)?;
    }
    Ok(shares)
}

impl Default for RunGroup {
    fn default() -> Self {
        Self {
            reservation_ids: Vec::new(),
            // What an authentication service that predates attempt models
            // uses; a current one decides the tier from `attempt_models`.
            line: SettleAiMessageLine {
                tier: SettleAiMessageTier::Premium,
                input_tokens: 0,
                cached_input_tokens: 0,
                output_tokens: 0,
                provider_cost_micros: 0,
            },
            attempts: Vec::new(),
            attempt_models: Vec::new(),
        }
    }
}

struct StoredHold {
    run_id: Uuid,
    organization_id: Uuid,
    reservation_id: Uuid,
    amount_minor: u64,
    maximum_public_usage: u64,
    max_provider_cost_micros: u64,
    max_tokens: u64,
    /// What the platform holds after the latest trim, when lowered.
    trimmed_minor: Option<u64>,
    /// Set for an unbilled staff attempt, which holds nothing on the platform.
    staff: Option<StaffHold>,
}

impl StoredHold {
    /// What the platform holds for this attempt now, in cents.
    fn current_minor(&self) -> u64 {
        self.trimmed_minor.unwrap_or(self.amount_minor)
    }
}

/// Where an unbilled staff attempt's pending cost is held: the listed staff
/// member's platform user and the UTC day it was held on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StaffHold {
    pub(super) platform_user_id: Uuid,
    pub(super) day: chrono::NaiveDate,
}

impl StaffHold {
    pub(super) fn of(
        platform_user_id: Option<Uuid>,
        day: Option<chrono::NaiveDate>,
    ) -> FinancialResult<Option<Self>> {
        match (platform_user_id, day) {
            (None, None) => Ok(None),
            (Some(platform_user_id), Some(day)) if !platform_user_id.is_nil() => Ok(Some(Self {
                platform_user_id,
                day,
            })),
            _ => Err(FinancialError::FundingDenied),
        }
    }
}

/// The provider cost of measured usage at the attempt's pinned rate, in micros.
fn measured_cost(
    record: &InvocationRecord,
    usage: ai_usage::domain::financial::TrustedTokenUsage,
) -> FinancialResult<u64> {
    Ok(record
        .admission
        .rate
        .tokens
        .price(usage)?
        .units()
        .div_ceil(1_000_000))
}

/// An attempt's worst case as a priced line: its prompt's byte bound and
/// wire output limit (`BeginInvocation::worst_case`) at `TokenRates::ceiling`,
/// what an attempt that may have billed without reporting is charged.
fn worst_case_line(record: &InvocationRecord) -> FinancialResult<TrimAiAttemptUsage> {
    let worst = record.admission.request.worst_case;
    Ok(TrimAiAttemptUsage {
        input_tokens: worst
            .input()
            .checked_add(worst.cache_read())
            .and_then(|sum| sum.checked_add(worst.cache_write()))
            .ok_or(FinancialError::ArithmeticOverflow)?,
        cached_input_tokens: 0,
        output_tokens: worst
            .output()
            .checked_add(worst.reasoning())
            .ok_or(FinancialError::ArithmeticOverflow)?,
        provider_cost_micros: record
            .admission
            .rate
            .tokens
            .ceiling(worst)?
            .units()
            .div_ceil(1_000_000),
    })
}

/// One attempt's usage as its hold trim reports it: the same token sums and
/// cost its settlement adds to the message line.
fn trim_usage(
    record: &InvocationRecord,
    usage: ai_usage::domain::financial::TrustedTokenUsage,
) -> FinancialResult<TrimAiAttemptUsage> {
    Ok(TrimAiAttemptUsage {
        input_tokens: usage
            .input()
            .checked_add(usage.cache_write())
            .ok_or(FinancialError::ArithmeticOverflow)?,
        cached_input_tokens: usage.cache_read(),
        output_tokens: usage
            .output()
            .checked_add(usage.reasoning())
            .ok_or(FinancialError::ArithmeticOverflow)?,
        provider_cost_micros: measured_cost(record, usage)?,
    })
}

/// Hold `micros` of listed staff's AI as pending cost on `day`, only when
/// their cost that day (AI in usage, outside actions, settled and pending
/// prepaid AI) stays within `cap_micros` with it. One conditional update: a
/// concurrent holder waits on the day's row and re-checks the cap against
/// what it committed, so holds together never pass the cap. False when it
/// would pass the cap.
pub(super) async fn hold_staff_cost(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    staff: StaffHold,
    micros: u64,
    cap_micros: u64,
) -> FinancialResult<bool> {
    sqlx::query!(
        r#"INSERT INTO amalgament_staff_cost_day (platform_user_id, day)
           VALUES ($1, $2) ON CONFLICT (platform_user_id, day) DO NOTHING"#,
        staff.platform_user_id,
        staff.day,
    )
    .execute(&mut **tx)
    .await?;
    let held = sqlx::query_scalar!(
        r#"UPDATE amalgament_staff_cost_day AS d
           SET pending_ai_micros = d.pending_ai_micros + $3::BIGINT
           WHERE d.platform_user_id = $1 AND d.day = $2
             AND amalgament_staff_usage_micros($1, $2) + d.outside_micros
                 + d.prepaid_ai_micros + d.pending_ai_micros + $3::BIGINT <= $4::BIGINT
           RETURNING d.pending_ai_micros"#,
        staff.platform_user_id,
        staff.day,
        db_integer(micros)?,
        db_integer(cap_micros)?,
    )
    .fetch_optional(&mut **tx)
    .await?;
    Ok(held.is_some())
}

/// Replace `held` micros of pending staff cost with the attempt's real
/// `cost` (zero for a released attempt) on the day it was held.
pub(super) async fn settle_staff_cost(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    staff: StaffHold,
    held: u64,
    cost: u64,
) -> FinancialResult<()> {
    let moved = sqlx::query!(
        r#"UPDATE amalgament_staff_cost_day
           SET pending_ai_micros = pending_ai_micros - $3::BIGINT,
               prepaid_ai_micros = prepaid_ai_micros + $4::BIGINT
           WHERE platform_user_id = $1 AND day = $2 AND pending_ai_micros >= $3::BIGINT"#,
        staff.platform_user_id,
        staff.day,
        db_integer(held)?,
        db_integer(cost)?,
    )
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if moved != 1 {
        // The pending cost this attempt held is missing: a broken invariant,
        // left for reconciliation rather than guessed.
        tracing::error!(
            alert = "staff_pending_cost_missing",
            staff_day = %staff.day,
            held, cost,
            "unbilled staff attempt's pending cost is missing"
        );
        return Err(FinancialError::FundingDenied);
    }
    Ok(())
}

impl StoredHold {
    fn authorize(
        &self,
        request: &BeginInvocation,
        maximum_public_usage: u64,
        budget: PlatformAttemptBudget,
    ) -> FinancialResult<FundingAuthorization> {
        // A platform hold holds a positive amount; an unbilled staff attempt
        // holds nothing on the platform.
        let amount_ok = match self.staff {
            None => self.amount_minor > 0,
            Some(_) => self.amount_minor == 0,
        };
        if self.run_id != request.run_id.as_uuid()
            || self.organization_id.is_nil()
            || !amount_ok
            || self.maximum_public_usage != maximum_public_usage
            || self.max_provider_cost_micros != budget.provider_cost_micros
            || self.max_tokens != budget.total_tokens
        {
            return Err(FinancialError::FundingDenied);
        }
        Ok(FundingAuthorization {
            id: FundingAuthorizationId::try_from(self.reservation_id)?,
            invocation_id: request.invocation_id,
            maximum_public_usage: ai_usage::domain::financial::PublicUsage::from_units(
                maximum_public_usage,
            ),
        })
    }
}

/// Whether a refused hold's answer carries the busy code: an organization
/// that never bought credit has its most AI calls in flight.
pub(super) fn refused_as_busy(details: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(details)
        .ok()
        .and_then(|body| body.get("code")?.as_str().map(|code| code == "ai_busy"))
        .unwrap_or(false)
}

/// Whether a refused hold's answer carries the spending-limit code.
fn refused_for_limit(details: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(details)
        .ok()
        .and_then(|body| {
            body.get("code")?
                .as_str()
                .map(|code| code == "ai_limit_reached")
        })
        .unwrap_or(false)
}

/// How many holds `run_id` has, read on the caller's connection.
async fn run_holds(connection: &mut sqlx::PgConnection, run_id: RunId) -> FinancialResult<usize> {
    let count = sqlx::query_scalar!(
        "SELECT count(*) FROM ai_platform_attempt_funding WHERE run_id = $1",
        run_id.as_uuid(),
    )
    .fetch_one(connection)
    .await?
    .unwrap_or(0);
    usize::try_from(count).map_err(|_| FinancialError::ArithmeticOverflow)
}

/// Whether a host has closed `run_id`, read on the caller's connection.
async fn run_closed(connection: &mut sqlx::PgConnection, run_id: RunId) -> FinancialResult<bool> {
    Ok(sqlx::query_scalar!(
        "SELECT EXISTS(SELECT 1 FROM ai_platform_run_completion WHERE run_id = $1)",
        run_id.as_uuid(),
    )
    .fetch_one(connection)
    .await?
    .unwrap_or(false))
}

pub(super) fn nonnegative(value: i64) -> FinancialResult<u64> {
    u64::try_from(value).map_err(|_| FinancialError::ArithmeticOverflow)
}

fn positive(value: i64) -> FinancialResult<u64> {
    let value = nonnegative(value)?;
    if value == 0 {
        return Err(FinancialError::FundingDenied);
    }
    Ok(value)
}

pub(super) fn db_integer(value: u64) -> FinancialResult<i64> {
    i64::try_from(value).map_err(|_| FinancialError::ArithmeticOverflow)
}

impl InvocationFunding for PgPlatformFunding {
    fn authorize(
        &self,
        request: BeginInvocation,
        rate: RateSnapshot,
    ) -> FinancialFuture<'_, FundingAuthorization> {
        Box::pin(async move {
            rate.require_model(&request.model)?;
            let prepared = self
                .journal
                .prepared(request.invocation_id)
                .await?
                .ok_or(FinancialError::InvocationNotFound)?;
            prepared.request.check_replay(&request)?;
            if prepared.rate != rate {
                return Err(FinancialError::RateModelMismatch);
            }
            let maximum_public_usage = rate.tokens.ceiling(request.token_budget)?.units();
            let budget = PlatformAttemptBudget::from_invocation(&request, &rate)?;
            db_integer(maximum_public_usage)?;
            db_integer(budget.provider_cost_micros)?;
            db_integer(budget.total_tokens)?;

            // The invocation lock deduplicates concurrent retries of one
            // attempt across the platform call. The run lock is taken only
            // after it, around the closed check and the insert, so attempts
            // of one run reserve in parallel instead of queueing on the run
            // lock while each holds a connection. Lock order: invocation, run.
            let mut tx = self.pool.begin().await?;
            sqlx::query!(
                "SELECT pg_advisory_xact_lock(hashtextextended($1::text, 8401))",
                request.invocation_id.as_uuid().to_string(),
            )
            .execute(&mut *tx)
            .await?;
            if run_closed(&mut tx, request.run_id).await? {
                return Err(FinancialError::FundingDenied);
            }
            if let Some(hold) = Self::stored_in(&mut tx, request.invocation_id).await? {
                tx.commit().await?;
                return self
                    .arm(&request, &hold, maximum_public_usage, budget)
                    .await;
            }
            let receipt = self
                .platform
                .amalgament_reserve_ai_attempt(
                    request.user.as_ref(),
                    request.run_id.as_uuid(),
                    request.invocation_id.as_uuid(),
                    budget.provider_cost_micros,
                    budget.total_tokens,
                    None,
                    // The platform may hold the quote into the organization's
                    // negative cap rather than refuse at its available credit.
                    true,
                )
                .await
                .map_err(|error| match error {
                    // No room under the monthly spending limit: an owner
                    // can raise it. Otherwise no credit: the person can add
                    // credit or pick a cheaper model.
                    AuthServiceClientError::PaymentRequired { details } => {
                        if refused_for_limit(&details) {
                            FinancialError::SpendLimitReached
                        } else if refused_as_busy(&details) {
                            FinancialError::Busy
                        } else {
                            FinancialError::InsufficientCredit
                        }
                    }
                    // A former member: a refusal, not an outage.
                    AuthServiceClientError::NotFound | AuthServiceClientError::Forbidden => {
                        FinancialError::FundingDenied
                    }
                    // Past the message's attempt limit: the turn ends, and a
                    // retry would be refused the same way.
                    AuthServiceClientError::Unprocessable { .. } => {
                        tracing::warn!(run_id = %request.run_id.as_uuid(), "AI message reached its attempt limit");
                        FinancialError::FundingDenied
                    }
                    other => {
                        FinancialError::Infrastructure(rootcause::report!(other).into_dynamic())
                    }
                })?;
            let payer = match receipt {
                AiAttemptReceipt::Held(hold) => {
                    if hold.reservation_id.is_nil()
                        || hold.organization_id.is_nil()
                        || hold.amount_minor == 0
                    {
                        return Err(FinancialError::FundingDenied);
                    }
                    Payer::Platform(hold)
                }
                // The platform held nothing, answering the person as listed
                // staff. Never run unbilled on that answer alone: confirm the
                // person is listed staff, and hold the attempt against their
                // own daily cap below. A staff check that cannot answer
                // refuses.
                AiAttemptReceipt::Unbilled { organization_id } => {
                    if organization_id.is_nil() {
                        return Err(FinancialError::FundingDenied);
                    }
                    let staff = self
                        .platform
                        .amalgament_staff_budget(request.user.as_ref())
                        .await
                        .map_err(|error| {
                            FinancialError::Infrastructure(rootcause::report!(error).into_dynamic())
                        })?;
                    let Some(staff) = staff else {
                        tracing::warn!(
                            run_id = %request.run_id.as_uuid(),
                            "platform answered unbilled for a person not listed as staff; refused"
                        );
                        return Err(FinancialError::FundingDenied);
                    };
                    Payer::Staff {
                        organization_id,
                        staff,
                    }
                }
            };
            // A host may have closed the run during the platform call. The
            // run lock fences that against closure: a closed run stores no new
            // hold, and the unarmed platform hold expires on its own.
            sqlx::query!(
                "SELECT pg_advisory_xact_lock(hashtextextended($1::text, 8402))",
                request.run_id.as_uuid().to_string(),
            )
            .execute(&mut *tx)
            .await?;
            if run_closed(&mut tx, request.run_id).await? {
                return Err(FinancialError::FundingDenied);
            }
            if run_holds(&mut tx, request.run_id).await? >= MAX_MESSAGE_ATTEMPTS {
                tracing::warn!(run_id = %request.run_id.as_uuid(), "AI message reached its attempt limit");
                return Err(FinancialError::FundingDenied);
            }
            let (organization_id, reservation_id, amount_minor, staff) = match payer {
                Payer::Platform(hold) => (
                    hold.organization_id,
                    hold.reservation_id,
                    hold.amount_minor,
                    None,
                ),
                Payer::Staff {
                    organization_id,
                    staff,
                } => {
                    let held = StaffHold {
                        platform_user_id: staff.platform_user_id,
                        day: chrono::Utc::now().date_naive(),
                    };
                    // Same transaction as the attempt's record: a crash before
                    // commit holds nothing, and settlement or the orphan sweep
                    // frees what a committed attempt holds.
                    if !hold_staff_cost(
                        &mut tx,
                        held,
                        budget.provider_cost_micros,
                        staff.daily_cap_micros,
                    )
                    .await?
                    {
                        tracing::warn!(
                            run_id = %request.run_id.as_uuid(),
                            "listed staff reached their daily AI cap; refused"
                        );
                        return Err(FinancialError::FundingDenied);
                    }
                    // Never sent anywhere: it only keys this attempt's record.
                    (organization_id, Uuid::now_v7(), 0, Some(held))
                }
            };
            sqlx::query!(
                r#"INSERT INTO ai_platform_attempt_funding
                   (invocation_id, run_id, organization_id, reservation_id, amount_minor,
                    maximum_public_usage, max_provider_cost_micros, max_tokens,
                    staff_platform_user_id, staff_day)
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
                   ON CONFLICT (invocation_id) DO NOTHING"#,
                request.invocation_id.as_uuid(),
                request.run_id.as_uuid(),
                organization_id,
                reservation_id,
                db_integer(amount_minor)?,
                db_integer(maximum_public_usage)?,
                db_integer(budget.provider_cost_micros)?,
                db_integer(budget.total_tokens)?,
                staff.map(|held| held.platform_user_id),
                staff.map(|held| held.day),
            )
            .execute(&mut *tx)
            .await?;
            // Read back on this connection: the invocation lock makes the
            // stored hold this receipt's, never a concurrent retry's.
            let hold = Self::stored_in(&mut tx, request.invocation_id)
                .await?
                .ok_or(FinancialError::FundingDenied)?;
            if hold.reservation_id != reservation_id
                || hold.organization_id != organization_id
                || hold.amount_minor != amount_minor
                || hold.staff != staff
            {
                // Dropping the transaction undoes any staff hold taken.
                return Err(FinancialError::FundingDenied);
            }
            tx.commit().await?;
            self.arm(&request, &hold, maximum_public_usage, budget)
                .await
        })
    }

    fn finalize(&self, record: InvocationRecord) -> FinancialFuture<'_, FundingHandoff> {
        Box::pin(async move {
            validate_final_record(&record)?;
            let request = &record.admission.request;
            let maximum_public_usage = record
                .admission
                .rate
                .tokens
                .ceiling(request.token_budget)?
                .units();
            let budget = PlatformAttemptBudget::from_invocation(request, &record.admission.rate)?;
            let hold = self
                .stored(request.invocation_id)
                .await?
                .ok_or(FinancialError::FundingDenied)?;
            let funding = hold.authorize(request, maximum_public_usage, budget)?;
            if funding != record.admission.funding {
                return Err(FinancialError::FundingDenied);
            }
            let settled = sqlx::query_scalar!(
                "SELECT settled_at IS NOT NULL FROM ai_platform_run_completion WHERE run_id = $1",
                request.run_id.as_uuid(),
            )
            .fetch_optional(&self.pool)
            .await?
            .flatten()
            .unwrap_or(false);
            if settled {
                return Ok(FundingHandoff::Acknowledged);
            }
            self.trim(&record, &hold).await;
            // The journal already owns durable evidence. The host may continue
            // its run while the platform hold remains reserved for settlement.
            Ok(FundingHandoff::Deferred)
        })
    }
}
