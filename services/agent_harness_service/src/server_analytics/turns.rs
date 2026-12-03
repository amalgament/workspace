//! `ai_turn_finished` events: one per finished agent-session turn, whatever
//! runtime ran it, captured as the person the turn ran for.
//!
//! The session's actor reads each turn's end off the ACP frames it carries
//! (OpenCode, Cursor, `macrod` and the in-process agent alike) and hands it to
//! [`SessionTurns`], which reduces it to the agent crate's [`TurnRecord`] and
//! gives it to the process's turn observer, [`PostHogTurns`]. That is the only
//! place a turn is recorded, so none is counted twice.

#[cfg(test)]
mod test;

use agent::{TurnFailureReason, TurnObserver, TurnOutcome, TurnRecord};
use agent_session::domain::ports::{SessionTurnAnalytics, SessionTurnEnd, SessionTurnRecord};

use super::{ServerAnalytics, Subject};

/// One finished agent turn: model, outcome, failure reason, no content.
pub const AI_TURN_FINISHED: &str = "ai_turn_finished";

/// Captures every finished turn in this process.
pub struct PostHogTurns(pub ServerAnalytics);

impl TurnObserver for PostHogTurns {
    fn observe(&self, record: TurnRecord) {
        let properties = record.properties();
        self.0
            .capture(Subject::User(record.user), AI_TURN_FINISHED, properties);
    }
}

/// Send every turn this process finishes to PostHog, when capture is on.
/// Call once at startup.
pub fn install(analytics: &ServerAnalytics) {
    if !analytics.is_enabled() {
        return;
    }
    if !agent::install_turn_observer(std::sync::Arc::new(PostHogTurns(analytics.clone()))) {
        tracing::warn!("a turn observer was already installed");
    }
}

/// The `feature` every agent-session turn is grouped by, matching
/// `$ai_generation`'s.
const AGENT_SESSION_FEATURE: &str = "agent_session";

/// Hands every finished agent-session turn to the installed turn observer.
/// Does nothing when none is installed (capture off).
#[derive(Debug, Clone, Copy, Default)]
pub struct SessionTurns;

impl SessionTurnAnalytics for SessionTurns {
    fn turn_finished(&self, record: SessionTurnRecord) {
        agent::observe_turn(|| turn_record(record));
    }
}

/// A session's finished turn as the record `ai_turn_finished` is built from:
/// a refusal reduced to its fixed reason, its text dropped here.
#[must_use]
pub fn turn_record(record: SessionTurnRecord) -> TurnRecord {
    let (outcome, failure_reason) = match record.end {
        SessionTurnEnd::Succeeded => (TurnOutcome::Succeeded, None),
        SessionTurnEnd::Cancelled => (TurnOutcome::Cancelled, None),
        SessionTurnEnd::Refused { message, data } => (
            TurnOutcome::Failed,
            Some(TurnFailureReason::from_error(&message, data.as_ref())),
        ),
        SessionTurnEnd::Disconnected => {
            (TurnOutcome::Failed, Some(TurnFailureReason::Disconnected))
        }
    };
    TurnRecord {
        user: record.user,
        feature: AGENT_SESSION_FEATURE,
        model: record.model,
        outcome,
        failure_reason,
        steps_done: record.steps_done,
        duration: record.duration,
    }
}
