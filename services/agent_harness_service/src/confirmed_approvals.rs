//! The person's own approval of a program's confirmed send or create
//! (owner decision, 2026-11-25): anything that leaves the workspace needs a
//! real, server-verified approval, and text the model writes never counts.
//!
//! A program in an agent session that calls `macro.email.sendConfirmed` or
//! `macro.calendar.createConfirmed` opens a card for that exact call in its
//! turn (`agent_egress`'s `SessionMcpExchange::ask_program_outward`), shown to
//! the person whose account would send it, and is told it waits. The rerun of
//! the identical call in the same turn sends once they clicked Approve: the
//! approval is single use, bound to the session, the turn, the tool and the
//! call's canonical arguments, and minted only by the approval route, which
//! refuses every program. Installed once at startup; until then every
//! session program's confirmed action is refused.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use agent_egress::domain::service::SessionMcpExchange;
use agent_session::domain::model::AgentSessionId;
use async_trait::async_trait;
use macro_user_id::user_id::MacroUserIdStr;
use serde_json::Value;

/// The argument the model writes its quote of the person's reply into. Left
/// out of the approval's key and card: it decides nothing.
pub const USER_CONFIRMATION: &str = "userConfirmation";

/// How long a rerun waits on a card still open. None: the program's own
/// clock is not known here, so it is told to end and run again instead.
const NO_WAIT: Duration = Duration::ZERO;

/// Told to a program when no approvals are installed.
pub const UNAVAILABLE: &str =
    "Nothing was sent: the person's approval could not be asked for here. Try again shortly.";

/// Asks the person about a session program's outward call. Object safe: it
/// is installed process wide.
#[async_trait]
pub trait ConfirmedActionApprovals: Send + Sync {
    /// `None` when `user` approved this exact call (`tool`, `arguments`) in
    /// `session`'s current turn on its card; otherwise what the program is
    /// told instead (waiting for the card, declined, or no turn).
    async fn ask(
        &self,
        session: AgentSessionId,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        arguments: Value,
    ) -> Result<Option<String>, String>;
}

static APPROVALS: OnceLock<Arc<dyn ConfirmedActionApprovals>> = OnceLock::new();

/// Install the process's approvals; a second install is ignored.
pub fn install(approvals: Arc<dyn ConfirmedActionApprovals>) {
    if APPROVALS.set(approvals).is_err() {
        tracing::warn!("confirmed-action approvals were installed twice; keeping the first");
    }
}

/// The installed approvals, if any.
pub fn installed() -> Option<&'static Arc<dyn ConfirmedActionApprovals>> {
    APPROVALS.get()
}

/// A confirmed action's arguments as the card shows them and the approval
/// is keyed on: everything but the model's quote.
#[must_use]
pub fn approval_arguments(arguments: &Value) -> Value {
    let mut arguments = arguments.clone();
    if let Some(object) = arguments.as_object_mut() {
        object.remove(USER_CONFIRMATION);
    }
    arguments
}

/// [`ConfirmedActionApprovals`] over the session egress's approval cards.
pub struct EgressApprovals<Egress>(pub Arc<Egress>);

#[async_trait]
impl<Egress> ConfirmedActionApprovals for EgressApprovals<Egress>
where
    Egress: SessionMcpExchange + 'static,
{
    async fn ask(
        &self,
        session: AgentSessionId,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        arguments: Value,
    ) -> Result<Option<String>, String> {
        let grant = self.0.session_grant(session).await.map_err(|error| {
            tracing::error!(?error, %session, "could not read a session for a confirmed action");
            UNAVAILABLE.to_owned()
        })?;
        self.0
            .ask_program_outward(&grant, user, tool, arguments, NO_WAIT)
            .await
            .map_err(|error| {
                tracing::error!(?error, %session, tool, "could not ask about a confirmed action");
                UNAVAILABLE.to_owned()
            })
    }
}
