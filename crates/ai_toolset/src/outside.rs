//! Outside actions run by native tools (owner decision 2026-11-10): a tool
//! that writes to an app outside the workspace (sending an email through the
//! person's connected mailbox, changing their calendar) is admitted before it
//! runs and charged only when it succeeds.
//!
//! Which tools count comes from their annotations, which every tool must
//! declare: one that reaches outside Macro ([`ToolAnnotations::open_world`])
//! and changes something is an outside action, unless it is on
//! [`NOT_OUTSIDE_ACTIONS`]. A new tool of that kind is metered unless it is
//! deliberately listed there.
//!
//! The process installs its meter once at startup ([`install`]), or says it
//! deliberately meters nothing ([`declare_unmetered`]). A process that did
//! neither fails closed for an agent's or unattended call: an outside action
//! from an agent session or from background work is refused, since nothing
//! says it is allowed uncharged; a person's own call still runs. A user tool
//! (one a person confirms on a card) is metered when the person's
//! confirmation runs it, not when the model drafts it.

#[cfg(test)]
mod test;

pub mod reach;

pub use reach::{Reach, reach};

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use macro_user_id::user_id::MacroUserIdStr;

use crate::{ToolAnnotations, ToolKind};

/// Open-world tools that change something but are not outside actions: they
/// run code, models or imports, which are priced or free on their own terms.
pub const NOT_OUTSIDE_ACTIONS: &[&str] = &[
    // Code runs and agents: their own calls are metered where they leave.
    "BashCodeExecution",
    "TextEditorCodeExecution",
    "ExecuteCode",
    "DispatchCodingAgent",
    "CreateAgentSession",
    "Subagent",
    // AI, charged as AI.
    "GenerateImage",
    // Imports are free however they happen (owner decision 2026-11-10).
    "ImportFromCrm",
    "ImportFromJira",
    "ImportFromLinear",
    "ImportFromNotion",
    "ImportNotionPage",
    "ImportSite",
    "ImportWithMapping",
];

/// Whether a call to tool `name` with these annotations is an outside action.
pub fn is_outside_action(name: &str, annotations: &ToolAnnotations) -> bool {
    annotations.open_world
        && annotations.kind != ToolKind::ReadOnly
        && !NOT_OUTSIDE_ACTIONS.contains(&name)
}

/// Who is behind a call, as the server knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallOrigin<'a> {
    /// An agent session, by the server's own id: its record decides.
    Session(&'a str),
    /// A person is driving it.
    Person,
    /// No person and no session: background work. The default.
    Unattended,
    /// Background work in one run of a routine, by the run's id (signed in
    /// its credential): unattended, and held to the per-run limit. An id
    /// that is not a UUID is refused by the meter.
    UnattendedRun(&'a str),
}

/// A charge to finish when the tool ends, opaque to this crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideCharge(
    /// The meter's own id for the charge.
    pub String,
);

/// The meter's answer for one call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutsideGate {
    /// Run it; finish `charge` afterwards when there is one.
    Run {
        /// The charge to finish, when the call is charged.
        charge: Option<OutsideCharge>,
    },
    /// Do not run it; the model reads this text.
    Refuse(String),
}

/// The future a meter call resolves to.
pub type MeterFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The process's outside-action meter.
pub trait OutsideActionMeter: Send + Sync {
    /// Admit one call by `user`. An error means the meter could not answer:
    /// the call is refused.
    /// `origin` says who is behind the call (see
    /// [`crate::RequestContext::outside_origin`]); `reach` says whether it
    /// touches only the person's own data ([`reach()`]).
    fn admit<'a>(
        &'a self,
        user: &'a MacroUserIdStr<'static>,
        tool: &'a str,
        origin: CallOrigin<'a>,
        reach: Reach,
    ) -> MeterFuture<'a, Result<OutsideGate, ()>>;
    /// Report how an admitted, charged call ended.
    fn finish<'a>(
        &'a self,
        user: &'a MacroUserIdStr<'static>,
        charge: OutsideCharge,
        succeeded: bool,
    ) -> MeterFuture<'a, ()>;
}

static METER: OnceLock<Arc<dyn OutsideActionMeter>> = OnceLock::new();

/// Set when the process meters nothing on purpose (outside actions off).
static UNMETERED: OnceLock<()> = OnceLock::new();

/// Say this process meters no outside action on purpose (its outside-action
/// configuration is off), so a missing meter lets agent and unattended
/// calls run uncharged instead of refusing them.
pub fn declare_unmetered() {
    let _ = UNMETERED.set(());
}

/// Whether this process said it meters nothing on purpose.
pub fn declared_unmetered() -> bool {
    UNMETERED.get().is_some()
}

/// Told to the model when no meter is installed and nothing said metering is
/// off: an agent's or unattended outside action is refused.
pub const NO_METER: &str = "Nothing was sent. Actions in outside apps can't be checked here, so they are off. Tell the person who asked.";

/// Install the process's meter. Only the first install takes effect; later
/// ones return false.
pub fn install(meter: Arc<dyn OutsideActionMeter>) -> bool {
    METER.set(meter).is_ok()
}

/// The installed meter, if any.
pub fn meter() -> Option<&'static Arc<dyn OutsideActionMeter>> {
    METER.get()
}

/// Told to the model when the meter cannot answer.
pub const PAUSED: &str =
    "Nothing was sent. Actions in outside apps are paused for a moment. Try again shortly.";

/// Run `call` as an outside action when `meter` is given: admitted first,
/// refused with a tool error the model reads, finished as charged only when
/// it returns a result. `arguments` are the call's, exactly as the tool runs
/// them, and decide its [`Reach`]. Public for the routes that run an
/// outside-action tool themselves instead of through a toolset's dispatch.
pub async fn metered<F, T>(
    meter: Option<&Arc<dyn OutsideActionMeter>>,
    user: &MacroUserIdStr<'static>,
    origin: CallOrigin<'_>,
    tool: &str,
    arguments: &serde_json::Value,
    call: F,
) -> crate::ToolResult<T>
where
    F: Future<Output = crate::ToolResult<T>>,
{
    let Some(meter) = meter else {
        return call.await;
    };
    let charge = match meter
        .admit(user, tool, origin, reach(tool, arguments))
        .await
    {
        Ok(OutsideGate::Run { charge }) => charge,
        Ok(OutsideGate::Refuse(text)) => return Err(refused(text)),
        Err(()) => return Err(refused(PAUSED.to_owned())),
    };
    let result = call.await;
    if let Some(charge) = charge {
        meter.finish(user, charge, result.is_ok()).await;
    }
    result
}

/// [`metered`] for a call already known to be an outside action: with no
/// meter installed, a person's call runs uncharged, and an agent's or
/// unattended call runs only when the process declared it meters nothing
/// ([`declare_unmetered`]); otherwise it is refused with [`NO_METER`].
pub async fn metered_outside<F, T>(
    meter: Option<&Arc<dyn OutsideActionMeter>>,
    user: &MacroUserIdStr<'static>,
    origin: CallOrigin<'_>,
    tool: &str,
    arguments: &serde_json::Value,
    call: F,
) -> crate::ToolResult<T>
where
    F: Future<Output = crate::ToolResult<T>>,
{
    if meter.is_none() && origin != CallOrigin::Person && !declared_unmetered() {
        return Err(refused(NO_METER.to_owned()));
    }
    metered(meter, user, origin, tool, arguments, call).await
}

fn refused(description: String) -> crate::ToolCallError {
    crate::ToolCallError {
        internal_error: anyhow::anyhow!("outside action refused"),
        description,
    }
}
