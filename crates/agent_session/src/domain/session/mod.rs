//! Protocol state and actor shell for one agent-runtime connection.

pub(crate) mod actors;
// The file layout (session/session.rs) is a deliberate organizational
// choice: logic in `session`, vocabulary in `types`.
mod runaway;
#[allow(clippy::module_inception)]
mod session;
pub(crate) mod telemetry;
mod types;
mod watchdog;

#[cfg(test)]
mod tests;

pub use runaway::{
    DEFAULT_MAX_REPEATS, DEFAULT_MAX_TOOL_CALLS, RunawayGuard, TURN_RUNAWAY, TURN_RUNAWAY_CODE,
};
pub(crate) use runaway::{Runaway, TurnCalls};
pub use session::SessionMachine;
pub(crate) use session::initialize_request;
pub use types::{
    CloseReason, Effect, HandshakeStatus, InitializationContext, Input, PermissionPolicy,
    RuntimeStatus, SessionRestoreSupport, StopReason,
};
pub use watchdog::{
    DEFAULT_CANCEL_GRACE, DEFAULT_TURN_IDLE, NoPersonWaits, PersonWaits, TURN_TIMED_OUT,
    TURN_TIMED_OUT_CODE, TurnWatchdog,
};
pub(crate) use watchdog::{StopCause, stopped_answer};
