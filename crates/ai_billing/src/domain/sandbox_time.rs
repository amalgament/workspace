//! Sandbox machine time, paid from the same prepaid credits as AI.
//!
//! Owner decision (2026-11-19): every cost of running Amalgament, AI and
//! sandbox time alike, comes out of one credit bill. So sandbox time rides
//! the platform holds and message settlement AI attempts use, with no plan or
//! bill of its own:
//!
//! - A **stretch** is one running period of one sandbox. It is one platform
//!   message (its run id), settled once.
//! - A **slice** is one prepaid hold inside it, an attempt of that message,
//!   for a fixed number of minutes at the sandbox's provider cost. A stretch
//!   holds its first slice before the sandbox starts and another before the
//!   held time runs out.
//! - Settlement charges the minutes the provider billed, covered by the armed
//!   slices in order and never more than they hold. Each slice is named as
//!   [`SANDBOX_TIME_MODEL`], which is on no standard-model list, so the
//!   platform prices the stretch like premium AI: provider cost under the
//!   same rate card and margin. Nothing here or in the product shows that
//!   margin or a per-minute price to a customer.
//! - Listed staff are held against their own daily cost cap and charged
//!   nothing, exactly as their AI is.

use chrono::{DateTime, Utc};
use macro_uuid::Uuid;

#[cfg(test)]
mod test;

/// The model id each slice of a stretch is settled under. Not a model on the
/// platform's standard list, so the stretch is priced as premium AI is.
pub const SANDBOX_TIME_MODEL: &str = "sandbox/time";

/// The token bound sent with each slice's hold. Sandbox time has no tokens;
/// the hold's price comes from its provider cost, and the platform takes a
/// positive bound, so one keeps any token-based quote at its floor.
pub const SANDBOX_TIME_TOKENS: u64 = 1;

/// Why sandbox time could not be funded or recorded.
#[derive(Debug, thiserror::Error)]
pub enum SandboxFundingError {
    /// The session is not billable to its owner, so nothing may run for it.
    #[error("the session is not billable")]
    NotBillable,
    /// The owner's organization has no credit for more time, or reached its
    /// spending limit, or the person is no longer a member.
    #[error("no credit for sandbox time")]
    OutOfCredit,
    /// The stretch already holds as many slices as one platform message may.
    /// The caller settles it and opens a new one.
    #[error("the stretch holds as many slices as one message allows")]
    StretchFull,
    /// The stretch was stopped; it takes no more time.
    #[error("the stretch is already stopped")]
    Stopped,
    /// The database or the platform could not answer. Fail closed.
    #[error("sandbox funding unavailable: {0}")]
    Internal(rootcause::Report),
}

/// Why a stretch ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::IntoStaticStr, strum::EnumString)]
#[strum(serialize_all = "snake_case")]
pub enum StopReason {
    /// The sandbox sat idle and was stopped.
    Idle,
    /// The harness stopped it on shutdown.
    Shutdown,
    /// The session ended and the sandbox was deleted.
    Deleted,
    /// The credit ran out and the sandbox was stopped, its work kept.
    OutOfCredit,
    /// It never came up; charged nothing.
    Failed,
    /// Its shape changed; a new stretch prices the new shape.
    Resized,
    /// A later stretch of the same session replaced it, as after a restart.
    Replaced,
    /// Its harness disappeared and the reconcile job closed it.
    Orphaned,
    /// It reached the slice limit of one message and a new stretch went on.
    Rotated,
}

/// A stretch as the reconcile job and recovery read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StretchRecord {
    /// The stretch's run id: its platform message.
    pub run_id: Uuid,
    /// The session the sandbox runs.
    pub session_id: Uuid,
    /// The provider's instance id, once it existed.
    pub instance_id: Option<String>,
    /// When the provider started billing, if it was asked to.
    pub started_at: Option<DateTime<Utc>>,
    /// The last time a harness saw it running.
    pub last_alive_at: DateTime<Utc>,
    /// When it stopped, once it did.
    pub stopped_at: Option<DateTime<Utc>>,
    /// The minutes the provider billed for it, recorded at the stop.
    pub billed_minutes: Option<u64>,
    /// The minutes its armed slices hold.
    pub funded_minutes: u64,
}

/// A session's latest stretch, as the stopped-disk sweeper reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionActivity {
    /// The session.
    pub session_id: Uuid,
    /// Whether that stretch is still running.
    pub open: bool,
    /// When the sandbox was last running: its stop, or its last heartbeat.
    pub last_active: DateTime<Utc>,
    /// Whether its work was saved back when it stopped; `None` when not
    /// checked.
    pub work_saved: Option<bool>,
}

/// The provider cost of `minutes` at `minute_cost_nanos`, in micro-dollars,
/// rounded up. `None` on overflow.
#[must_use]
pub fn cost_micros(minutes: u64, minute_cost_nanos: u64) -> Option<u64> {
    minutes
        .checked_mul(minute_cost_nanos)
        .map(|nanos| nanos.div_ceil(1_000))
}

/// How many of `used` minutes each slice covers, given each slice's minutes
/// in order. Slices fill in order; minutes past the last slice are covered by
/// none, so the charge never passes what the slices hold.
#[must_use]
pub fn cover(used: u64, slices: &[u64]) -> Vec<u64> {
    let mut left = used;
    slices
        .iter()
        .map(|minutes| {
            let covered = left.min(*minutes);
            left -= covered;
            covered
        })
        .collect()
}
