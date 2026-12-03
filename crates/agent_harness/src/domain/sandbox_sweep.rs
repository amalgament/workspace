//! Deleting sandboxes no session owns any more.
//!
//! A provider that bills a stopped sandbox for its disk needs something to
//! delete the ones that were left behind: a spawn that died half way, a
//! teardown that failed, a session deleted while its replica was down. That
//! is a sweep, and it is its own small port rather than a method on
//! [`crate::domain::ports::ContainerManager`], because only a provider with
//! that cost has anything to sweep.

use agent_session::domain::model::AgentSessionId;

use crate::domain::error::Result;

/// Answers whether a session still exists, for a sweep deciding what to
/// delete.
pub trait LiveSessions: Send + Sync + 'static {
    /// Whether `session` still exists and could come back for its sandbox.
    ///
    /// An `Err` means the question could not be answered. A sweep treats that
    /// as "keep the sandbox": it deletes only on a clear no.
    fn is_live(&self, session: AgentSessionId) -> impl Future<Output = Result<bool>> + Send;
}

/// What one sweep saw and did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepReport {
    /// Sandboxes the provider listed, ours or not.
    pub listed: usize,
    /// Of those, the ones this deployment created.
    pub ours: usize,
    /// Orphans deleted.
    pub deleted: usize,
    /// Kept because their session is live.
    pub kept_live: usize,
    /// Kept because they are too new to judge.
    pub kept_young: usize,
    /// Kept because something about them could not be read or checked.
    pub kept_unknown: usize,
    /// Orphans left for the next sweep because this one reached its limit.
    pub deferred: usize,
    /// Orphans whose delete failed.
    pub failed: usize,
}

/// A sandbox provider that can delete the sandboxes it created for sessions
/// that are gone.
pub trait SandboxSweeper: Send + Sync + 'static {
    /// List this deployment's sandboxes and delete those whose session
    /// `live` says no longer exists.
    ///
    /// Bounded: one sweep deletes at most the provider's configured number.
    /// It never touches a sandbox it cannot prove this deployment created.
    fn sweep<Sessions: LiveSessions>(
        &self,
        live: &Sessions,
    ) -> impl Future<Output = Result<SweepReport>> + Send;
}
