//! Research data (treg) bought for an organization, paid from the same
//! prepaid credits as AI, at exactly its cost.
//!
//! Owner decision (2026-11-20): research is billed at cost, with no fee
//! and no margin, on the one credit bill. It rides the platform holds and
//! message settlement AI attempts use:
//!
//! - A research **run** is one or more platform messages, settled once each.
//! - A **batch** of data calls is one attempt of its message, held at the
//!   batch's worst case before the calls go out and trimmed to what treg
//!   reported once they finish. A trimmed hold is never under one credit, so
//!   calls are funded in batches, not one hold per call.
//! - Every attempt is named [`RESEARCH_MODEL`]. The authentication service
//!   prices a message at cost only when every attempt carries that name, and
//!   the platform only when the message was held at cost from its first
//!   hold, so no AI attempt can be charged at cost.
//! - Each call bills at least [`MIN_CALL_COST_MICROS`], free calls included.
//!   Nothing here or in the product shows a per-call or per-message credit
//!   cost to a customer.

/// The model id every research attempt is held, trimmed and settled under.
pub const RESEARCH_MODEL: &str = "research/treg";

/// The least one data call bills, in micro-dollars ($0.001), whatever treg
/// charged for it (owner and money decision, 2026-11-20).
pub const MIN_CALL_COST_MICROS: u64 = 1_000;

/// The token bound sent with each research hold. Research has no tokens;
/// the platform takes a positive bound.
pub const RESEARCH_TOKENS: u64 = 1;

use std::collections::HashMap;
use std::future::Future;

use chrono::{DateTime, Utc};

use macro_user_id::user_id::MacroUserIdStr;
use macro_uuid::Uuid;

#[cfg(test)]
mod test;

/// Spending limits a research hold is checked against, in micro-dollars of
/// treg cost. The prospecting domain owns their values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResearchLimits {
    /// The most one run may spend.
    pub run_micros: u64,
    /// The most one team may spend on research in a UTC day, routines included.
    pub team_day_micros: u64,
}

/// A new research run, paid by `user`'s organization.
#[derive(Debug, Clone)]
pub struct NewResearchRun<'a> {
    /// Minted by the caller (UUIDv7).
    pub run_id: Uuid,
    /// The workspace (team) the run belongs to; its daily limit applies.
    pub team_id: Uuid,
    /// Who the run spends for.
    pub user: &'a MacroUserIdStr<'static>,
}

/// A held batch of data calls: the calls may go out once this exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResearchBatch {
    /// The batch's id, its attempt id on the platform.
    pub batch_id: Uuid,
}

/// How a batch of calls ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchOutcome {
    /// treg reported what the batch cost, in micro-dollars.
    Reported(u64),
    /// The calls may have reached treg but nothing says what they cost: the
    /// batch is charged its held worst case.
    Unknown,
    /// Provably no call went out: the hold is released, nothing charged.
    Unsent,
}

/// What a batch charges, in micro-dollars: what treg reported, but at least
/// [`MIN_CALL_COST_MICROS`] a call; `None` on overflow.
#[must_use]
pub fn batch_cost_micros(reported: u64, calls: u32) -> Option<u64> {
    let floor = MIN_CALL_COST_MICROS.checked_mul(u64::from(calls))?;
    Some(reported.max(floor))
}

/// Why research could not be funded or recorded.
#[derive(Debug, thiserror::Error)]
pub enum ResearchFundingError {
    /// The run would pass its spending limit.
    #[error("the research run reached its spending limit")]
    RunLimit,
    /// The team would pass its daily research limit.
    #[error("the workspace reached its daily research limit")]
    DayLimit,
    /// No credit left for the batch's hold.
    #[error("not enough prepaid credit for this research")]
    OutOfCredit,
    /// No room under the workspace's monthly spending limit.
    #[error("the workspace's monthly spending limit is reached")]
    SpendLimitReached,
    /// The person is not a member of a paying organization.
    #[error("research is not billable for this person")]
    NotBillable,
    /// The run is closed; it takes no more batches.
    #[error("the research run is closed")]
    Closed,
    /// The database or the platform could not answer. Fail closed.
    #[error("research funding unavailable: {0}")]
    Internal(rootcause::Report),
}

/// Funding for research runs. Implemented on the platform's prepaid holds
/// (`outbound::pg_research_funding`).
pub trait ResearchFunding: Send + Sync {
    /// Record a new run. Spends nothing.
    fn open_run(
        &self,
        run: NewResearchRun<'_>,
    ) -> impl Future<Output = Result<(), ResearchFundingError>> + Send;

    /// Hold `max_cost_micros` (the batch's worst case) for `calls` data calls,
    /// after checking `limits`. A refusal holds nothing.
    fn hold(
        &self,
        run_id: Uuid,
        calls: u32,
        max_cost_micros: u64,
        limits: ResearchLimits,
    ) -> impl Future<Output = Result<ResearchBatch, ResearchFundingError>> + Send;

    /// Record how a held batch ended, and lower its hold to what it used.
    fn finish(
        &self,
        batch: ResearchBatch,
        outcome: BatchOutcome,
    ) -> impl Future<Output = Result<(), ResearchFundingError>> + Send;

    /// Close the run and settle it once. A batch never finished is charged
    /// its worst case. Returns the credits charged; a replay answers the same.
    fn settle(
        &self,
        run_id: Uuid,
    ) -> impl Future<Output = Result<u64, ResearchFundingError>> + Send;

    /// What the run has spent so far, in micro-dollars: finished batches at
    /// their cost, open ones at their worst case.
    fn spent(&self, run_id: Uuid)
    -> impl Future<Output = Result<u64, ResearchFundingError>> + Send;

    /// The credits each of `run_ids` was charged, from its settlement
    /// (immediate or by recovery). A run not settled yet is absent.
    fn charged(
        &self,
        run_ids: &[Uuid],
    ) -> impl Future<Output = Result<HashMap<Uuid, u64>, ResearchFundingError>> + Send;

    /// The credits `team_id`'s research runs opened since `since` were
    /// charged, routines included; runs not settled yet count nothing.
    fn charged_since(
        &self,
        team_id: Uuid,
        since: DateTime<Utc>,
    ) -> impl Future<Output = Result<u64, ResearchFundingError>> + Send;
}
