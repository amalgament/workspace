//! The turn watchdog: a turn that makes no progress for too long is stopped.
//!
//! Progress is any frame the runtime sends while the turn is in flight (a
//! reply chunk, a tool call starting or finishing, a thought). A turn waiting
//! on a person is not idle: an ACP permission request or a held question
//! pauses the watch, and so does a tool call held for the owner's approval,
//! which only the host knows about ([`PersonWaits`]).
//!
//! On expiry the session asks the runtime to cancel (`session/cancel`) and
//! gives it [`TurnWatchdog::grace`] to answer. Either way the log ends the
//! turn with [`TURN_TIMED_OUT`]: the runtime's answer to the prompt is
//! replaced by that error (an ordinary turn end), or, when it never answers,
//! the error is logged and the connection is closed
//! ([`super::CloseReason::TurnTimedOut`]). The host then hears only the stop:
//! it fails the turn and dispatches its queue onto a fresh runtime.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use agent_client_protocol::RawJsonRpcMessage;
use agent_client_protocol::schema::v1::RequestId;

use crate::domain::model::AgentSessionId;

/// What the person reads when a turn was stopped for making no progress.
pub const TURN_TIMED_OUT: &str = "This reply took too long and was stopped. Try again.";

/// The stable code a timed-out turn's error carries, for clients that map
/// codes to their own words.
pub const TURN_TIMED_OUT_CODE: &str = "turn_timed_out";

/// JSON-RPC's internal-error code.
const INTERNAL_ERROR: i64 = -32603;

/// How long a lookup of [`PersonWaits`] may take before the turn is treated
/// as waiting on someone (unknown is never idle).
pub(crate) const PERSON_WAITS_LOOKUP: Duration = Duration::from_secs(5);

/// The default idle limit: no progress for this long stops the turn.
pub const DEFAULT_TURN_IDLE: Duration = Duration::from_secs(5 * 60);

/// The default time the runtime has to answer the cancel.
pub const DEFAULT_CANCEL_GRACE: Duration = Duration::from_secs(30);

/// Whether a session's turn is waiting on a person outside the ACP stream:
/// a tool call the host holds for the owner's approval. Object safe (boxed
/// future) so one instance serves every session.
pub trait PersonWaits: Send + Sync {
    /// Whether `session` has a held call waiting on a person now. An
    /// implementation that cannot tell answers `true`.
    fn waiting_on_person(
        &self,
        session: AgentSessionId,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + '_>>;
}

/// Knows of no holds: only ACP permission requests and questions pause.
pub struct NoPersonWaits;

impl PersonWaits for NoPersonWaits {
    fn waiting_on_person(
        &self,
        _: AgentSessionId,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(std::future::ready(false))
    }
}

/// A session connection's turn watchdog.
#[derive(Clone)]
pub struct TurnWatchdog {
    idle: Duration,
    grace: Duration,
    waits: Arc<dyn PersonWaits>,
}

impl std::fmt::Debug for TurnWatchdog {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TurnWatchdog")
            .field("idle", &self.idle)
            .field("grace", &self.grace)
            .finish_non_exhaustive()
    }
}

impl TurnWatchdog {
    /// Stop a turn after `idle` with no progress, giving the runtime `grace`
    /// to answer its cancel; `waits` says when a person holds it up.
    #[must_use]
    pub fn new(idle: Duration, grace: Duration, waits: Arc<dyn PersonWaits>) -> Self {
        Self { idle, grace, waits }
    }

    /// How long a turn may go without progress.
    #[must_use]
    pub fn idle(&self) -> Duration {
        self.idle
    }

    /// How long the runtime has to answer the cancel.
    #[must_use]
    pub fn grace(&self) -> Duration {
        self.grace
    }

    /// Whether `session` is waiting on a person the host knows about. A
    /// lookup that takes too long counts as waiting: an unknown answer must
    /// never stop a turn a person may be deciding on, so the watch pauses
    /// and asks again after the next idle limit.
    pub(crate) async fn waiting_on_person(&self, session: AgentSessionId) -> bool {
        tokio::time::timeout(PERSON_WAITS_LOOKUP, self.waits.waiting_on_person(session))
            .await
            .unwrap_or_else(|_| {
                tracing::warn!(%session, "could not tell whether a person holds the turn; pausing its watchdog");
                true
            })
    }
}

/// Why the session stopped a turn for its runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StopCause {
    /// No progress for the watchdog's idle limit.
    TimedOut,
    /// The runaway guard tripped (`super::runaway`).
    Runaway,
}

impl StopCause {
    fn message(self) -> &'static str {
        match self {
            Self::TimedOut => TURN_TIMED_OUT,
            Self::Runaway => super::runaway::TURN_RUNAWAY,
        }
    }

    fn code(self) -> &'static str {
        match self {
            Self::TimedOut => TURN_TIMED_OUT_CODE,
            Self::Runaway => super::runaway::TURN_RUNAWAY_CODE,
        }
    }

    /// The close reason when the runtime did not answer the cancel.
    pub(crate) fn close_reason(self) -> super::CloseReason {
        match self {
            Self::TimedOut => super::CloseReason::TurnTimedOut,
            Self::Runaway => super::CloseReason::TurnRunaway,
        }
    }
}

/// The error a stopped turn's prompt is answered with, for `request_id`.
pub(crate) fn stopped_answer(
    request_id: &RequestId,
    cause: StopCause,
) -> Option<RawJsonRpcMessage> {
    serde_json::from_value(serde_json::json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "error": {
            "code": INTERNAL_ERROR,
            "message": cause.message(),
            "data": {"code": cause.code(), "retriable": true},
        },
    }))
    .inspect_err(|error| tracing::error!(?error, "could not build a stopped turn's answer"))
    .ok()
}
