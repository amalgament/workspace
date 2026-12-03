//! Workspace AI billed to a linked platform organization's credits.
//!
//! Before new AI work, admission asks whether the organization may spend
//! ([`TeamBridge::credit_check`]). After it, counted usage of linked users is
//! closed into batches per organization and each batch is posted to the
//! platform, which charges it idempotently by batch id ([`charge_usage`]).

#[cfg(test)]
mod test;

use std::{
    future::Future,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

pub use authentication_service_client::amalgament_credits::{
    PlatformCreditCheck, PlatformCreditDenial, PlatformImportCheck,
};
use macro_auth::amalgament::{PlatformOrgId, PlatformUserId};
use macro_user_id::user_id::MacroUserIdStr;
use thiserror::Error;
use tracing::Instrument;
use uuid::Uuid;

use super::{BridgeError, TeamBridge, TeamMemberLinks};

/// Why a batch was not charged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChargeFailure {
    /// The platform could not be reached or failed (network, 5xx). Not the
    /// batch's fault: it does not count toward "stuck".
    Unavailable,
    /// The platform refused the batch: held (423) or malformed (4xx).
    Refused,
    /// A prepaid platform refused AI usage in the batch
    /// (`prepaid_ai_in_batch`): counted usage no funded run paid for. Never
    /// charged; reported every pass, and counts toward "stuck".
    PrepaidAi,
}

/// The platform's answer for a current or former member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreditDecision {
    Allowed,
    /// Allowed and never billed to the organization: the person is listed
    /// unlimited staff on the platform (owner decision 2026-11-13).
    Unbilled,
    Denied(PlatformCreditDenial),
}

/// Listed staff's own daily cost at which the operator is emailed once.
pub const STAFF_ALERT_MICROS: i64 = 25_000_000;

/// What one staff outside call is counted at: our worst per-call cost.
pub const STAFF_OUTSIDE_CALL_MICROS: i64 = 10_000;

/// Counted usage of one organization's linked users, charged as one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeBatch {
    pub id: Uuid,
    pub org: PlatformOrgId,
    /// Sum of each row's cost rounded up to a millionth of a USD.
    pub cost_micros: i64,
    pub calls: i64,
    /// Agent actions this batch charges.
    pub actions: ActionUnits,
    /// One line per chat message (or per call that serves no message), for
    /// the platform's rate card. Their costs add up to `cost_micros`.
    pub lines: Vec<ChargeLine>,
}

impl ChargeBatch {
    /// The AI calls the platform is told this batch carries. A batch holds
    /// AI usage or agent actions, never both. An action batch is stored with
    /// its action count in `calls` (the table requires `calls > 0`) but sends
    /// 0: a prepaid platform refuses any batch that carries AI calls.
    #[must_use]
    pub fn sent_calls(&self) -> i64 {
        if self.actions.is_empty() {
            self.calls
        } else {
            0
        }
    }
}

/// How the platform prices a line: a standard message by its rate card,
/// research data at exactly its cost, anything else at cost plus the fee.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChargeTier {
    Standard,
    Premium,
    /// Research data at its cost, no fee or margin (owner decision
    /// 2026-11-20). Only a message whose every attempt is research.
    AtCost,
}

impl ChargeTier {
    /// A prepaid message's tier from its attempts (recorded model, served
    /// chat): standard only when it has attempts and every one is a chat
    /// call on a `standard` model, named exactly or as a dated variant
    /// (`<id>-<date>`). The same rule the batch lines apply in SQL, over
    /// the same list (`AMALGAMENT_STANDARD_AI_MODELS`).
    ///
    /// At cost only when every attempt is research
    /// ([`ai_billing::domain::research::RESEARCH_MODEL`]). A research attempt
    /// in a message with any other attempt makes it premium, never at cost
    /// and never standard, whatever the standard list says.
    pub fn of_message<'a>(
        attempts: impl IntoIterator<Item = (&'a str, bool)>,
        standard: &[String],
    ) -> Self {
        let attempts: Vec<(&str, bool)> = attempts.into_iter().collect();
        let research = |model: &str| model == ai_billing::domain::research::RESEARCH_MODEL;
        if !attempts.is_empty() && attempts.iter().all(|(model, _)| research(model)) {
            return Self::AtCost;
        }
        let mut any = false;
        for (model, chat) in attempts {
            any = true;
            if research(model) {
                return Self::Premium;
            }
            let listed = standard.iter().any(|id| {
                model == id
                    || model
                        .strip_prefix(id.as_str())
                        .is_some_and(|rest| rest.starts_with('-'))
            });
            if !chat || !listed {
                return Self::Premium;
            }
        }
        if any { Self::Standard } else { Self::Premium }
    }
}

/// The calls of one chat message within a batch, or one call that serves no
/// message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeLine {
    pub tier: ChargeTier,
    pub input_tokens: i64,
    pub cached_input_tokens: i64,
    pub output_tokens: i64,
    /// Sum of the line's rows' costs, each rounded up to a millionth of a USD.
    pub cost_micros: i64,
}

/// Charged agent-action units (the platform prices a unit): a write unit is
/// one write, a bulk unit is 10 records changed in one call (at least 1 a
/// call), an import unit is 1,000 records imported (at least 1 a call).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ActionUnits {
    pub writes: i64,
    pub bulk_units: i64,
    pub import_units: i64,
    /// Outside actions: calls a job or an agent made to an app outside the
    /// workspace through our Composio or Pipedream account (owner decision
    /// 2026-11-10).
    pub outside_calls: i64,
    /// Outside actions to apps in Composio's most expensive tier, priced on
    /// their own and never free (owner decision 2026-11-10).
    pub outside_premium_calls: i64,
}

impl ActionUnits {
    pub fn is_empty(&self) -> bool {
        self.writes == 0
            && self.bulk_units == 0
            && self.import_units == 0
            && self.outside_calls == 0
            && self.outside_premium_calls == 0
    }
}

/// Why the platform refuses an outside action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutsideDenial {
    /// The organization has never bought credits.
    PurchaseRequired,
    /// The organization has never bought credits, and today's self-only
    /// actions allowed before a purchase are used up.
    SelfOnlyLimitReached,
    /// Charged, but no owner has acknowledged the price.
    AcknowledgementRequired,
    /// The organization made its daily maximum of outside actions.
    DailyCapReached,
    /// The run made its maximum of outside actions.
    RunCapReached,
    /// Unattended work, and no owner has approved the price yet.
    UnattendedAwaitsApproval,
    /// Charged, and the balance or the monthly limit has no room.
    Credit(PlatformCreditDenial),
}

/// The platform's answer for one outside action. `acknowledged` says whether
/// an owner has acknowledged today's price, whatever the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutsideDecision {
    pub acknowledged: bool,
    pub denial: Option<OutsideDenial>,
}

/// Counted usage of a linked organization that the platform has not charged
/// yet: rows no batch holds, plus batches not yet accepted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PendingUsage {
    /// Sum of each row's cost rounded up to a millionth of a USD.
    pub cost_micros: i64,
    /// Distinct chat messages among those rows.
    pub messages: i64,
    /// Input, cached input and output tokens of those chat rows, so the
    /// platform can estimate long messages high.
    pub tokens: i64,
    /// Charged agent actions not yet accepted by the platform.
    pub actions: ActionUnits,
}

/// What a credit check admits. A prepaid platform answers `prepaid_required`
/// for AI, whose attempts reserve holds instead, but still checks agent
/// actions, which are charged in batches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckPurpose {
    Ai,
    AgentAction,
}

impl CheckPurpose {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ai => "ai",
            Self::AgentAction => "agent_action",
        }
    }
}

/// The platform's credit ledger, reached with the bridge key.
#[allow(async_fn_in_trait)] // Internal port; implementations are owned by this service.
pub trait PlatformCredits: Send + Sync {
    /// Whether the organization may spend on new work of `purpose` for this
    /// person. A person who is no longer a member is denied with `NotMember`.
    async fn check_credit(
        &self,
        platform_user: PlatformUserId,
        platform_org: PlatformOrgId,
        pending: PendingUsage,
        purpose: CheckPurpose,
    ) -> Result<CreditDecision, BridgeError>;

    /// Charge a batch. Idempotent per batch id; returns the cents charged.
    async fn charge_batch(&self, batch: &ChargeBatch) -> Result<i64, ChargeFailure>;

    /// May the organization make one outside action? `charged` says it is
    /// past the free allowance; `premium` that it is to an app in the most
    /// expensive tier (always charged, at its own price, which the owner's
    /// acknowledgement must cover). Fails closed unless implemented.
    async fn check_outside_action(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
        _pending: PendingUsage,
        _charged: bool,
        _premium: bool,
    ) -> Result<OutsideDecision, BridgeError> {
        Err(BridgeError::Unavailable)
    }

    /// Whether this person is listed unlimited staff on the platform, asked
    /// for the person the workspace acts for. Fails closed (not staff)
    /// unless implemented.
    async fn is_staff(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
    ) -> Result<bool, BridgeError> {
        Ok(false)
    }

    /// Tell the operator that listed staff's own cost passed today's alert
    /// (an email, once per staff user and day, on the platform). Returns
    /// whether an email went out. Fails closed unless implemented.
    async fn alert_staff_cost(
        &self,
        _platform_user: PlatformUserId,
        _cost_micros: i64,
    ) -> Result<bool, BridgeError> {
        Err(BridgeError::Unavailable)
    }

    /// Tell the operator that an internal import limit tripped (an email,
    /// once per organization, app, limit and day, on the platform). The
    /// organization and app are absent for the all-organizations tripwire.
    /// Returns whether an email went out. Fails closed unless implemented.
    async fn alert_import_limit(
        &self,
        _member: Option<(PlatformUserId, PlatformOrgId)>,
        _alert: &ImportLimitAlert,
    ) -> Result<bool, BridgeError> {
        Err(BridgeError::Unavailable)
    }

    /// Has the organization ever bought credits (promotions do not count)?
    /// That lifts its free import allowance. Fails closed (the allowance
    /// stays) unless implemented.
    async fn has_purchased(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
    ) -> Result<bool, BridgeError> {
        Err(BridgeError::Unavailable)
    }
}

/// A prepaid hold tied to one provider attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttemptReservation {
    pub reservation_id: Uuid,
    /// Persist this organization with the hold: the member may leave before settlement.
    pub organization_id: Uuid,
    /// The exact number of cents the platform held.
    pub amount_minor: u64,
    pub replayed: bool,
}

/// The platform's answer to a prepaid hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptHold {
    /// The platform holds credit for the attempt.
    Held(AttemptReservation),
    /// The platform held nothing: it answered the person as listed staff,
    /// whose own AI is never billed to the organization. The workspace funds
    /// the attempt against the staff daily cap after confirming the person
    /// is listed staff; this answer alone never authorizes a provider call.
    Unbilled {
        /// The organization the person works in.
        organization_id: Uuid,
    },
}

/// A failed reservation never authorizes a provider call.
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum ReserveAttemptError {
    #[error("the user has no current platform organization")]
    NotMember,
    #[error("the organization cannot fund this attempt")]
    Denied,
    /// The organization's monthly spend limit refused the hold: a policy
    /// answer for the person, never an outage.
    #[error("the organization's spend limit is reached")]
    LimitReached,
    /// An organization that never bought credit has its most AI calls in
    /// flight: retry shortly. The platform's own words go to the person.
    #[error("AI is busy with other requests right now")]
    Busy,
    /// The platform has prepaid AI off and charges AI in batches; a prepaid
    /// workspace must not run AI against it.
    #[error("the platform has prepaid AI off")]
    PrepaidOff,
    #[error("the reservation conflicts with existing facts")]
    Conflict,
    #[error("the platform reservation is unavailable")]
    Unavailable,
}

/// The original payer and all holds of one completed AI message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepaidMessage {
    pub organization_id: PlatformOrgId,
    pub message_id: Uuid,
    pub reservation_ids: Vec<Uuid>,
    pub line: ChargeLine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageSettlement {
    pub charged_minor: u64,
    pub replayed: bool,
    /// Cents the message's price exceeded its holds by.
    pub exceeded_minor: u64,
    /// Cents of the price the platform could not charge. Still settled: the
    /// message is never posted again.
    pub uncharged_minor: u64,
}

#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum SettleMessageError {
    #[error("message settlement facts conflict with the original holds")]
    Conflict,
    /// The platform holds this message (423) until it has room to charge it;
    /// other messages keep settling.
    #[error("message settlement is held by the platform")]
    Held,
    #[error("message settlement is unavailable")]
    Unavailable,
}

#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum ReleaseAttemptError {
    #[error("attempt release facts conflict with the original hold")]
    Conflict,
    #[error("attempt release is unavailable")]
    Unavailable,
}

/// A hold after a trim: its amount in cents, and whether this trim lowered
/// or raised it (a platform raises a hold to an attempt that cost more).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrimmedHold {
    pub amount_minor: u64,
    pub trimmed: bool,
    pub raised: bool,
}

#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum TrimAttemptError {
    #[error("attempt trim facts conflict with the original hold")]
    Conflict,
    #[error("attempt trim is unavailable")]
    Unavailable,
}

#[allow(async_fn_in_trait)]
pub trait PrepaidPlatformCredits: Send + Sync {
    async fn reserve_attempt(
        &self,
        platform_user: PlatformUserId,
        platform_org: PlatformOrgId,
        message_id: Uuid,
        attempt_id: Uuid,
        max_provider_cost_micros: u64,
        max_tokens: u64,
        pricing: HoldPricing,
        allow_shortfall: bool,
    ) -> Result<AttemptHold, ReserveAttemptError>;

    async fn arm_attempt(
        &self,
        platform_user: PlatformUserId,
        platform_org: PlatformOrgId,
        message_id: Uuid,
        attempt_id: Uuid,
        reservation_id: Uuid,
    ) -> Result<bool, ReserveAttemptError>;

    async fn settle_message(
        &self,
        message: &PrepaidMessage,
    ) -> Result<MessageSettlement, SettleMessageError>;

    async fn release_attempt(
        &self,
        organization_id: PlatformOrgId,
        message_id: Uuid,
        attempt_id: Uuid,
        reservation_id: Uuid,
    ) -> Result<bool, ReleaseAttemptError>;

    /// Lower an armed hold to what its finished attempt (`line`) can add to
    /// its message's price, and the hold afterward. The
    /// platform only ever lowers a hold.
    async fn trim_attempt(
        &self,
        organization_id: PlatformOrgId,
        message_id: Uuid,
        attempt_id: Uuid,
        reservation_id: Uuid,
        line: &ChargeLine,
    ) -> Result<TrimmedHold, TrimAttemptError>;
}

impl<V: PrepaidPlatformCredits, R: TeamMemberLinks> TeamBridge<V, R> {
    /// Release only an original hold whose caller has proved no provider ran.
    /// The caller owns that journal proof; current membership is irrelevant.
    pub async fn release_ai_attempt(
        &self,
        organization_id: PlatformOrgId,
        message_id: Uuid,
        attempt_id: Uuid,
        reservation_id: Uuid,
    ) -> Result<bool, ReleaseAttemptError> {
        if message_id.is_nil() || attempt_id.is_nil() || reservation_id.is_nil() {
            return Err(ReleaseAttemptError::Conflict);
        }
        self.verifier
            .release_attempt(organization_id, message_id, attempt_id, reservation_id)
            .await
    }

    /// Lower an original hold once its attempt's usage is known. Like
    /// release and settlement, current membership is irrelevant: the
    /// platform checks the exact hold, and only lowers it.
    pub async fn trim_ai_attempt(
        &self,
        organization_id: PlatformOrgId,
        message_id: Uuid,
        attempt_id: Uuid,
        reservation_id: Uuid,
        line: &ChargeLine,
    ) -> Result<TrimmedHold, TrimAttemptError> {
        if message_id.is_nil()
            || attempt_id.is_nil()
            || reservation_id.is_nil()
            || line.input_tokens < 0
            || line.cached_input_tokens < 0
            || line.output_tokens < 0
            || line.cost_micros < 0
        {
            return Err(TrimAttemptError::Conflict);
        }
        self.verifier
            .trim_attempt(
                organization_id,
                message_id,
                attempt_id,
                reservation_id,
                line,
            )
            .await
    }

    /// Charge a completed message against its original payer's exact holds.
    /// Membership may have ended since admission; the platform verifies the holds.
    pub async fn settle_ai_message(
        &self,
        message: &PrepaidMessage,
    ) -> Result<MessageSettlement, SettleMessageError> {
        if message.message_id.is_nil()
            || message.reservation_ids.is_empty()
            || message.reservation_ids.len() > ai_billing::domain::financial::MAX_MESSAGE_ATTEMPTS
            || message.reservation_ids.iter().any(Uuid::is_nil)
            || {
                let mut ids = message.reservation_ids.clone();
                ids.sort_unstable();
                ids.dedup();
                ids.len() != message.reservation_ids.len()
            }
            || message.line.input_tokens < 0
            || message.line.cached_input_tokens < 0
            || message.line.output_tokens < 0
            || message.line.cost_micros < 0
        {
            return Err(SettleMessageError::Conflict);
        }
        self.verifier.settle_message(message).await
    }

    /// Arm only an existing hold belonging to this historically linked user.
    /// Current membership is checked at reservation time, not reconstructed here.
    pub async fn arm_ai_attempt(
        &self,
        macro_user: &MacroUserIdStr<'static>,
        organization_id: Uuid,
        message_id: Uuid,
        attempt_id: Uuid,
        reservation_id: Uuid,
    ) -> Result<bool, ReserveAttemptError> {
        let platform_org =
            PlatformOrgId::new(organization_id).ok_or(ReserveAttemptError::Conflict)?;
        let platform_user = self
            .links
            .platform_user_of(macro_user)
            .await
            .map_err(|_| ReserveAttemptError::Unavailable)?
            .ok_or(ReserveAttemptError::NotMember)?;
        self.verifier
            .arm_attempt(
                platform_user,
                platform_org,
                message_id,
                attempt_id,
                reservation_id,
            )
            .await
    }

    /// Resolve the trusted workspace identity before making a prepaid hold.
    /// With `allow_shortfall` the platform holds the quote while it fits
    /// available credit plus the organization's negative cap.
    pub async fn reserve_ai_attempt(
        &self,
        macro_user: &MacroUserIdStr<'static>,
        message_id: Uuid,
        attempt_id: Uuid,
        max_provider_cost_micros: u64,
        max_tokens: u64,
        pricing: HoldPricing,
        allow_shortfall: bool,
    ) -> Result<AttemptHold, ReserveAttemptError> {
        if max_tokens == 0 {
            return Err(ReserveAttemptError::Denied);
        }
        let (platform_user, platform_org) = self
            .links
            .platform_identity_of(macro_user)
            .await
            .map_err(|error| match error {
                BridgeError::NotFound => ReserveAttemptError::NotMember,
                _ => ReserveAttemptError::Unavailable,
            })?
            .ok_or(ReserveAttemptError::NotMember)?;
        self.verifier
            .reserve_attempt(
                platform_user,
                platform_org,
                message_id,
                attempt_id,
                max_provider_cost_micros,
                max_tokens,
                pricing,
                allow_shortfall,
            )
            .await
    }
}

/// How the platform sizes a hold and pins its message's price: as AI, or
/// research at cost. Decided here from the attempt's model, never taken
/// from the caller as a flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldPricing {
    Ai,
    AtCost,
}

impl HoldPricing {
    /// At cost only for the research model; anything else, or none, is AI.
    pub fn of_model(model: Option<&str>) -> Self {
        if model == Some(ai_billing::domain::research::RESEARCH_MODEL) {
            Self::AtCost
        } else {
            Self::Ai
        }
    }
}

/// Durable batches over counted `ai_usage`.
#[allow(async_fn_in_trait)] // Internal port; implementations are owned by this service.
pub trait ChargeBatches: Send + Sync {
    /// For every linked organization, close its linked users' counted usage
    /// that no batch holds yet into one new batch. Returns how many batches
    /// were created; an organization with no such usage gets none.
    ///
    /// With `billable`, only those users' usage is taken: the charge pass
    /// passes the people it just confirmed are not staff, so usage from
    /// staff (or from anyone the pass did not ask about) that lands after
    /// the check waits for the next pass instead of being billed. `None`
    /// takes every linked user's usage.
    async fn close_batches(&self, billable: Option<&[String]>) -> Result<usize, BridgeError>;

    /// Batches the platform has not accepted yet, oldest first.
    async fn uncharged(&self) -> Result<Vec<ChargeBatch>, BridgeError>;

    /// The linked people with counted usage no batch holds yet, with the
    /// organization it would be charged to. Empty unless implemented.
    async fn open_usage_people(
        &self,
    ) -> Result<Vec<(PlatformUserId, PlatformOrgId, MacroUserIdStr<'static>)>, BridgeError> {
        Ok(Vec::new())
    }

    /// Mark a person's usage no batch holds yet as never billed: it keeps
    /// its real cost and stays out of every charge batch. Fails closed
    /// unless implemented.
    async fn mark_unbilled(&self, _user: &MacroUserIdStr<'static>) -> Result<u64, BridgeError> {
        Err(BridgeError::Unavailable)
    }

    /// The AI usage a batch carries, per model: (model, calls, cost in
    /// micros). Empty unless implemented.
    async fn batch_models(&self, _batch: Uuid) -> Result<Vec<(String, i64, i64)>, BridgeError> {
        Ok(Vec::new())
    }

    /// Record the platform's acceptance of a batch.
    async fn mark_charged(&self, batch: Uuid, charged_minor: i64) -> Result<(), BridgeError>;

    /// Record a post the platform did not accept, so the next pass tries
    /// other batches first. A refusal also counts toward the batch being
    /// reported as stuck; an outage does not.
    async fn mark_attempted(&self, batch: Uuid, refused: bool) -> Result<(), BridgeError>;
}

impl<V: PlatformCredits, R: TeamMemberLinks> TeamBridge<V, R> {
    /// Whether a Macro user's AI work may be charged to platform credits.
    ///
    /// A user with no platform link is outside the bridge. A linked user no
    /// longer on a linked team is still governed by the platform and is
    /// denied, so a former member cannot fall back to workspace allowances.
    pub async fn credit_check(
        &self,
        macro_user: &MacroUserIdStr<'static>,
        staff_cap_micros: i64,
    ) -> Result<PlatformCreditCheck, BridgeError> {
        let (platform_user, platform_org) = match self.links.platform_identity_of(macro_user).await
        {
            Ok(Some(identity)) => identity,
            Ok(None) => return Ok(PlatformCreditCheck::NotLinked),
            Err(BridgeError::NotFound) => {
                return Ok(PlatformCreditCheck::Denied(PlatformCreditDenial::NotMember));
            }
            Err(error) => return Err(error),
        };
        // Usage awaiting its batch counts as spent, so the batching delay
        // cannot let an organization spend past its balance.
        let pending = self.links.pending_usage(platform_org).await?;
        Ok(
            match self
                .verifier
                .check_credit(platform_user, platform_org, pending, CheckPurpose::Ai)
                .await?
            {
                CreditDecision::Allowed => PlatformCreditCheck::Allowed,
                // Listed staff: never billed to the organization, held to
                // our own daily cap instead.
                CreditDecision::Unbilled => {
                    // Unbilled AI is only for listed staff; anyone else the
                    // platform answered this for has no budget here.
                    if !self.verifier.is_staff(platform_user, platform_org).await? {
                        PlatformCreditCheck::Denied(PlatformCreditDenial::SupportNoBudget)
                    } else if self
                        .staff_within_cap(platform_user, 0, staff_cap_micros)
                        .await?
                    {
                        PlatformCreditCheck::Allowed
                    } else {
                        PlatformCreditCheck::Denied(PlatformCreditDenial::StaffLimitReached)
                    }
                }
                CreditDecision::Denied(reason) => PlatformCreditCheck::Denied(reason),
            },
        )
    }

    /// Whether listed staff may start more of their own work costing
    /// `adding_micros` today: their cost today (AI from usage, outside
    /// actions counted at our cost) stays within `cap_micros`. Past the
    /// alert threshold the operator is emailed once a day.
    pub async fn staff_within_cap(
        &self,
        platform_user: PlatformUserId,
        adding_micros: i64,
        cap_micros: i64,
    ) -> Result<bool, BridgeError> {
        let day = chrono::Utc::now().date_naive();
        let spent = self.links.staff_cost_today(platform_user, day).await?;
        self.alert_staff_cost_once(platform_user, day, spent)
            .await?;
        Ok(spent.saturating_add(adding_micros) <= cap_micros && spent < cap_micros)
    }

    /// Admit one piece of listed staff's own outside work costing
    /// `adding_micros`, counting it toward today's cost in the same atomic
    /// step that checks `cap_micros`, so concurrent calls never together
    /// pass the cap. Past the alert threshold the operator is emailed once
    /// a day.
    pub async fn staff_take_outside(
        &self,
        platform_user: PlatformUserId,
        adding_micros: i64,
        cap_micros: i64,
    ) -> Result<bool, BridgeError> {
        let day = chrono::Utc::now().date_naive();
        let taken = self
            .links
            .take_staff_outside_cost(platform_user, day, adding_micros, cap_micros)
            .await?;
        let spent = self.links.staff_cost_today(platform_user, day).await?;
        self.alert_staff_cost_once(platform_user, day, spent)
            .await?;
        Ok(taken)
    }

    /// Email the operator once for `day` when staff cost `spent` is past
    /// the alert. The day is claimed first, so concurrent checks send one
    /// email; a send that fails releases the claim, so a later check sends
    /// it instead of the day staying silent.
    async fn alert_staff_cost_once(
        &self,
        platform_user: PlatformUserId,
        day: chrono::NaiveDate,
        spent: i64,
    ) -> Result<(), BridgeError> {
        if spent < STAFF_ALERT_MICROS || !self.links.mark_staff_alerted(platform_user, day).await? {
            return Ok(());
        }
        if let Err(error) = self.verifier.alert_staff_cost(platform_user, spent).await {
            tracing::warn!(error = ?error, "staff cost alert could not be sent");
            if let Err(error) = self.links.clear_staff_alerted(platform_user, day).await {
                tracing::error!(error = ?error, "staff cost alert could not be re-armed");
            }
        }
        Ok(())
    }
}

/// An internal import limit that tripped, as the workspace reports it. Every
/// field is from a fixed set or a number; the platform renders fixed text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportLimitAlert {
    /// One of [`IMPORT_LIMITS`].
    pub limit: &'static str,
    /// The app's slug, absent for the all-organizations tripwire.
    pub app: Option<String>,
    /// A count to report, when there is one.
    pub calls: Option<u64>,
}

/// The import limits the platform knows.
pub const IMPORT_LIMITS: [&str; 7] = [
    "starts",
    "run_ceiling",
    "outside_runs",
    "org_day",
    "all_orgs_day",
    "managed_calls_50",
    "managed_calls_80",
];

/// The import limits that name no person and no app: totals across every
/// organization.
pub const ORGLESS_IMPORT_LIMITS: [&str; 3] =
    ["all_orgs_day", "managed_calls_50", "managed_calls_80"];

impl<V: PlatformCredits, R: TeamMemberLinks> TeamBridge<V, R> {
    /// Tell the operator about a tripped import limit. A person outside the
    /// bridge, or no longer on a linked team, has no platform organization to
    /// name: nothing is sent and the workspace keeps its record.
    pub async fn alert_import_limit(
        &self,
        macro_user: Option<&MacroUserIdStr<'static>>,
        alert: &ImportLimitAlert,
    ) -> Result<bool, BridgeError> {
        let member = match macro_user {
            None => None,
            Some(user) => match self.links.platform_identity_of(user).await {
                Ok(Some(identity)) => Some(identity),
                Ok(None) | Err(BridgeError::NotFound) => return Ok(false),
                Err(error) => return Err(error),
            },
        };
        match self.verifier.alert_import_limit(member, alert).await {
            Err(BridgeError::NotFound) => Ok(false),
            other => other,
        }
    }

    /// Whether a Macro user is listed unlimited staff in the organization
    /// they work in. Someone unlinked, or on no linked team, is not.
    pub async fn staff_check(
        &self,
        macro_user: &MacroUserIdStr<'static>,
    ) -> Result<bool, BridgeError> {
        Ok(self.staff_identity(macro_user).await?.is_some())
    }

    /// The platform user of a person who is listed unlimited staff, whose
    /// own daily cost is kept under it; `None` for anyone else.
    pub async fn staff_identity(
        &self,
        macro_user: &MacroUserIdStr<'static>,
    ) -> Result<Option<PlatformUserId>, BridgeError> {
        let (platform_user, platform_org) = match self.links.platform_identity_of(macro_user).await
        {
            Ok(Some(identity)) => identity,
            Ok(None) | Err(BridgeError::NotFound) => return Ok(None),
            Err(error) => return Err(error),
        };
        Ok(self
            .verifier
            .is_staff(platform_user, platform_org)
            .await?
            .then_some(platform_user))
    }

    /// Whether a Macro user's organization has bought credits, which lifts
    /// its free import allowance. A user with no platform link is outside the
    /// bridge; one no longer on a linked team keeps the allowance.
    pub async fn import_check(
        &self,
        macro_user: &MacroUserIdStr<'static>,
    ) -> Result<PlatformImportCheck, BridgeError> {
        let (platform_user, platform_org) = match self.links.platform_identity_of(macro_user).await
        {
            Ok(Some(identity)) => identity,
            Ok(None) => return Ok(PlatformImportCheck::NotLinked),
            Err(BridgeError::NotFound) => return Ok(PlatformImportCheck::NotPurchased),
            Err(error) => return Err(error),
        };
        Ok(
            match self
                .verifier
                .has_purchased(platform_user, platform_org)
                .await
            {
                Ok(true) => PlatformImportCheck::Purchased,
                Ok(false) | Err(BridgeError::NotFound) => PlatformImportCheck::NotPurchased,
                Err(error) => return Err(error),
            },
        )
    }
}

/// What one charge pass did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChargeReport {
    pub created: usize,
    pub charged: usize,
    pub failed: usize,
    /// Batches a prepaid platform refused for unfunded AI usage (also in
    /// `failed`).
    pub unfunded_ai: usize,
}

/// Close new batches, then post every uncharged batch. A batch that fails
/// stays uncharged and is posted again on the next pass; the platform's
/// idempotency per batch id makes a repeat after a lost response harmless.
pub async fn charge_usage<B: ChargeBatches, C: PlatformCredits>(
    batches: &B,
    credits: &C,
) -> Result<ChargeReport, BridgeError> {
    let mut report = ChargeReport::default();
    // Listed unlimited staff's own usage is never billed to the organization
    // they worked in (owner decision 2026-11-13): asked of the platform per
    // person before closing, and marked so no batch takes it. Only the
    // people confirmed not staff are closed, so usage that lands between
    // the check and the close is never billed by mistake. A person the
    // platform cannot answer for keeps their usage open for the next pass.
    let mut billable: Vec<String> = Vec::new();
    match batches.open_usage_people().await {
        Ok(people) => {
            for (platform_user, platform_org, user) in people {
                match credits.is_staff(platform_user, platform_org).await {
                    Ok(true) => {
                        if let Err(error) = batches.mark_unbilled(&user).await {
                            tracing::warn!(error = ?error, "marking staff usage unbilled failed");
                            return Err(error);
                        }
                    }
                    Ok(false) => billable.push(user.as_ref().to_owned()),
                    Err(error) => {
                        // Closing now could bill staff usage; skip this pass.
                        let skipped = SKIPPED_PASSES.fetch_add(1, Ordering::Relaxed) + 1;
                        tracing::error!(
                            error = ?error,
                            skipped_passes = skipped,
                            "staff check unavailable; no AI charges until it answers"
                        );
                        return Ok(report);
                    }
                }
            }
        }
        Err(error) => {
            let skipped = SKIPPED_PASSES.fetch_add(1, Ordering::Relaxed) + 1;
            tracing::error!(
                error = ?error,
                skipped_passes = skipped,
                "listing open usage failed; no AI charges until it works"
            );
            return Ok(report);
        }
    }
    SKIPPED_PASSES.store(0, Ordering::Relaxed);
    // Earlier batches are still posted when closing new ones fails.
    match batches.close_batches(Some(&billable)).await {
        Ok(created) => report.created = created,
        Err(error) => tracing::warn!(error = ?error, "closing AI charge batches failed"),
    }
    for batch in batches.uncharged().await? {
        let span = tracing::info_span!(
            "amalgament.charge_batch",
            batch_id = %batch.id,
            org_id = %batch.org.as_uuid(),
            cost_micros = batch.cost_micros,
            calls = batch.calls,
        );
        let charged = async {
            let charged_minor = credits.charge_batch(&batch).await.map_err(Some)?;
            batches
                .mark_charged(batch.id, charged_minor)
                .await
                .map_err(|_| None)
        }
        .instrument(span)
        .await;
        match charged {
            Ok(()) => report.charged += 1,
            Err(Some(ChargeFailure::PrepaidAi)) => {
                report.failed += 1;
                report.unfunded_ai += 1;
                // Counted AI usage a prepaid platform will never charge in a
                // batch: no funded run paid for it. Named by model every
                // pass, never retried silently.
                let models = batches.batch_models(batch.id).await.unwrap_or_default();
                for (model, calls, cost_micros) in &models {
                    tracing::error!(
                        alert = "prepaid_ai_unfunded_usage",
                        batch_id = %batch.id,
                        org_id = %batch.org.as_uuid(),
                        model = %model,
                        calls,
                        cost_micros,
                        "unfunded AI usage in a prepaid charge batch"
                    );
                }
                if models.is_empty() {
                    tracing::error!(
                        alert = "prepaid_ai_unfunded_usage",
                        batch_id = %batch.id,
                        org_id = %batch.org.as_uuid(),
                        cost_micros = batch.cost_micros,
                        calls = batch.calls,
                        "unfunded AI usage in a prepaid charge batch"
                    );
                }
                if let Err(error) = batches.mark_attempted(batch.id, true).await {
                    tracing::warn!(error = ?error, batch_id = %batch.id, "recording a failed charge attempt failed");
                }
            }
            Err(error) => {
                report.failed += 1;
                tracing::warn!(error = ?error, batch_id = %batch.id, "AI charge batch not charged; retrying next pass");
                let refused = matches!(error, Some(ChargeFailure::Refused));
                if let Err(error) = batches.mark_attempted(batch.id, refused).await {
                    tracing::warn!(error = ?error, batch_id = %batch.id, "recording a failed charge attempt failed");
                }
            }
        }
    }
    Ok(report)
}

/// Charge passes skipped in a row because staff could not be checked. Logged
/// with each skip so a stuck pass is visible; reset by a pass that closes.
static SKIPPED_PASSES: AtomicU64 = AtomicU64::new(0);

/// How often usage is closed into batches and posted.
pub const CHARGE_INTERVAL: Duration = Duration::from_secs(60);

/// Charge every [`CHARGE_INTERVAL`] until `shutdown` resolves. Shutdown is
/// checked between passes; a pass interrupted by the process ending leaves
/// nothing half done, since each batch commits on its own and posting is
/// idempotent.
pub async fn run_charge_worker<B: ChargeBatches, C: PlatformCredits>(
    batches: B,
    credits: C,
    interval: Duration,
    shutdown: impl Future<Output = ()> + Send,
) {
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            () = &mut shutdown => return,
            () = tokio::time::sleep(interval) => {}
        }
        let pass = charge_usage(&batches, &credits)
            .instrument(tracing::info_span!("amalgament.charge_usage"))
            .await;
        match pass {
            Ok(report) => tracing::info!(
                created = report.created,
                charged = report.charged,
                failed = report.failed,
                unfunded_ai = report.unfunded_ai,
                "amalgament AI charge pass finished"
            ),
            Err(error) => tracing::warn!(error = ?error, "amalgament AI charge pass failed"),
        }
    }
}
