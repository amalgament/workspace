//! Do-not-contact for the connected-app tools agents call (owner decision,
//! B2): one CRM gate, installed once at startup, checked by session egress
//! (through `agent_egress`'s `SendCheck`) and by chat's connectors
//! (`cognition::api::metered_connectors::ContactChecked`) whether or not
//! outside actions are metered. Until it is installed, every call that looks
//! like a send is refused.

use std::sync::{Arc, OnceLock};

use crm::domain::dnd::OutsideSendGate;
use macro_user_id::user_id::MacroUserIdStr;

static GATE: OnceLock<Arc<dyn OutsideSendGate>> = OnceLock::new();

/// Told to the agent when no gate is installed.
const UNCONFIGURED: &str =
    "Do-not-contact could not be checked, so nothing was sent. Try again later.";

/// Install the process's gate; a second install is ignored.
pub fn install(gate: Arc<dyn OutsideSendGate>) {
    if GATE.set(gate).is_err() {
        tracing::warn!("the do-not-contact gate was installed twice; keeping the first");
    }
}

/// Whether a gate is installed.
pub fn installed() -> bool {
    GATE.get().is_some()
}

/// Check a write a worker makes through a custom connection: always checked
/// as reaching anyone its arguments name, and refused when no gate is
/// installed, whatever it looks like.
pub async fn check_custom_write(
    user: &MacroUserIdStr<'_>,
    tool: &str,
    arguments: &serde_json::Value,
) -> Result<(), String> {
    match GATE.get() {
        Some(gate) => gate.check_reaching_call(user, tool, arguments).await,
        None => {
            tracing::error!(
                "custom connection write with no do-not-contact gate installed; refusing"
            );
            Err(UNCONFIGURED.into())
        }
    }
}

/// Check one connected-app call (`tool` as `<app slug>:<tool>`).
pub async fn check(
    user: &MacroUserIdStr<'_>,
    tool: &str,
    arguments: &serde_json::Value,
) -> Result<(), String> {
    match GATE.get() {
        Some(gate) => gate.check_call(user, tool, arguments).await,
        None if crm::domain::dnd::outside::looks_like_send(tool) => {
            tracing::error!("connected-app send with no do-not-contact gate installed; refusing");
            Err(UNCONFIGURED.into())
        }
        None => Ok(()),
    }
}

/// Check one connected-app call made with nobody watching each call (a
/// worker): also a send whenever its arguments name a recipient, whatever
/// the tool is called.
pub async fn check_reaching(
    user: &MacroUserIdStr<'_>,
    tool: &str,
    arguments: &serde_json::Value,
) -> Result<(), String> {
    match GATE.get() {
        Some(gate) => gate.check_reaching_call(user, tool, arguments).await,
        None if !matches!(
            crm::domain::dnd::outside::classify_reaching(tool, arguments),
            crm::domain::dnd::outside::OutsideCall::NotASend
        ) =>
        {
            tracing::error!("connected-app send with no do-not-contact gate installed; refusing");
            Err(UNCONFIGURED.into())
        }
        None => Ok(()),
    }
}

/// The installed gate as session egress's `SendCheck`.
pub struct EgressSendCheck;

#[async_trait::async_trait]
impl agent_egress::domain::ports::SendCheck for EgressSendCheck {
    async fn check(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        arguments: &serde_json::Value,
    ) -> Result<(), String> {
        check(user, tool, arguments).await
    }
}
