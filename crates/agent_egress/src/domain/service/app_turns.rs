//! Connected apps the owner approved a call on in the running turn.
//!
//! A program often reads around a write: it looks up the signed-in user,
//! creates a repository, then reads it back. In a turn the owner did not
//! prompt, each of those calls spends the owner's access and so waits for
//! them, one card each. Once the owner has approved a call on an app in a
//! turn, a later call on that app in the same turn that only reads
//! ([`reads_only`](crate::domain::approval::reads_only)) runs without
//! another card. Writes still ask every time, a refusal is not remembered,
//! and nothing carries into the next turn.

use std::collections::HashSet;
use std::sync::Mutex;

use agent_runtime_protocol::domain::action::AgentActionId;

use crate::domain::model::AgentSessionId;

/// The most turn approvals remembered at once. Past it the memory is
/// cleared, which costs at most one more card in the turns still running.
const MAX_REMEMBERED: usize = 4096;

/// In memory, per replica, like
/// [`GitTurnApprovals`](super::git_access::GitTurnApprovals): a call served
/// by another replica asks again.
#[derive(Default)]
pub(crate) struct AppTurnApprovals {
    approved: Mutex<HashSet<(AgentSessionId, AgentActionId, String)>>,
}

impl AppTurnApprovals {
    /// Whether the owner approved a call on `server_slug` in `session`'s
    /// turn `action`.
    pub(crate) fn approved(
        &self,
        session: AgentSessionId,
        action: AgentActionId,
        server_slug: &str,
    ) -> bool {
        self.approved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&(session, action, server_slug.to_owned()))
    }

    /// Remember that the owner approved a call on `server_slug` in
    /// `session`'s turn `action`. The session's earlier turns are forgotten:
    /// they can never be used again.
    pub(crate) fn remember(
        &self,
        session: AgentSessionId,
        action: AgentActionId,
        server_slug: &str,
    ) {
        let mut approved = self
            .approved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        approved.retain(|(held_session, held_action, _)| {
            *held_session != session || *held_action == action
        });
        if approved.len() >= MAX_REMEMBERED {
            approved.clear();
        }
        approved.insert((session, action, server_slug.to_owned()));
    }
}
