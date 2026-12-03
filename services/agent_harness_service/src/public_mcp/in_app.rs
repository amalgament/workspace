//! Calls from the workspace's own AI (an in-app chat session reaching this
//! server through the session egress), as opposed to connected agents and
//! API keys.
//!
//! Such a call carries the session's provenance (`ManagedAgentSession`, from
//! the egress-minted token's verified `agent_session_id` claim; the sandbox
//! never holds that token, only its session token). Owner decisions,
//! 2026-11-25:
//! - **Charging** matches the in-process engine: a person's own chat call is
//!   not charged as an agent action. Rate limits and the AI credit checks
//!   that guard starting work still apply ([`AgentActions::admit_in_app`]).
//! - **Deletes**: a chat turn is the person, and the egress card is the
//!   approval. A delete runs only when the egress card for this exact call
//!   was approved: same session, same JSON-RPC request, same tool and
//!   arguments, approved and not used yet ([`CardApprovals`]). The egress
//!   forwards an approved call only while its turn is still the running one,
//!   so the turn binding is the egress's. Connected agents and API keys keep
//!   their own path (a held delete in the workspace, or a refusal).
//!
//! [`AgentActions::admit_in_app`]: crate::public_mcp::agent_actions::AgentActions::admit_in_app

#[cfg(test)]
mod test;

use agent_egress::domain::approval::{MACRO_SERVER_SLUG, ToolApproval};
use agent_egress::domain::model::AgentSessionId;
use agent_egress::domain::ports::ToolApprovalStore;
use agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus;
use serde_json::Value;

/// How long after the owner approved a delete's card the call may use it.
/// The egress forwards an approved call at once; this only bounds a retry.
pub const CARD_WINDOW: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Whether an in-app session's delete was approved on its egress card.
/// Object safe: one per server, over the approval store.
#[async_trait::async_trait]
pub trait InAppDeleteApprovals: Send + Sync {
    /// Use the approval of `session`'s request `request_id`, once, when it
    /// approved `tool` with `arguments` on Macro's server.
    async fn approved(
        &self,
        session: AgentSessionId,
        request_id: &Value,
        tool: &str,
        arguments: &Value,
    ) -> bool;
}

/// [`InAppDeleteApprovals`] over the egress's approval records.
pub struct CardApprovals<Store> {
    store: Store,
}

impl<Store> CardApprovals<Store> {
    /// Read and claim approvals in `store`.
    pub fn new(store: Store) -> Self {
        Self { store }
    }
}

#[async_trait::async_trait]
impl<Store: ToolApprovalStore> InAppDeleteApprovals for CardApprovals<Store> {
    async fn approved(
        &self,
        session: AgentSessionId,
        request_id: &Value,
        tool: &str,
        arguments: &Value,
    ) -> bool {
        // Claimed first, so an approval is used once on any replica; a claim
        // that then does not cover the call fails closed.
        let id = match self
            .store
            .claim_approved(session, request_id, CARD_WINDOW)
            .await
        {
            Ok(Some(id)) => id,
            Ok(None) => return false,
            Err(error) => {
                tracing::warn!(?error, "could not read a delete's approval; refusing it");
                return false;
            }
        };
        match self.store.get(id).await {
            Ok(Some(approval)) => covers(&approval, session, tool, arguments),
            Ok(None) => false,
            Err(error) => {
                tracing::warn!(?error, "could not read a delete's approval; refusing it");
                false
            }
        }
    }
}

/// Whether `approval` is an approved card for `tool` with `arguments` on
/// Macro's server in `session`. The actor choice is not part of the call.
#[must_use]
pub fn covers(
    approval: &ToolApproval,
    session: AgentSessionId,
    tool: &str,
    arguments: &Value,
) -> bool {
    approval.status == ToolApprovalStatus::Approved
        && approval.session == session
        && approval.server_slug == MACRO_SERVER_SLUG
        && approval.tool_name == tool
        && without_actor(&approval.arguments) == without_actor(arguments)
}

fn without_actor(arguments: &Value) -> Value {
    let mut arguments = arguments.clone();
    if let Some(object) = arguments.as_object_mut() {
        object.remove(ai_toolset::actor::ACTING_AS);
    }
    arguments
}
