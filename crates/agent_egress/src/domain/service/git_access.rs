//! Whether a git request may spend the session owner's GitHub installation.
//!
//! Git through egress is minted on the owner's installation, with contents
//! write on the session's repository. It follows the rule a Macro or
//! connected-app tool call spending the owner's access already follows: it
//! runs in a turn the owner prompted, and in a turn anybody else prompted
//! (another person, or a bot on nobody's behalf) only once the owner
//! approves, through the same approval record, announcement and standing
//! approvals as a held tool call.
//!
//! "Anybody else" includes nobody: a system turn (a notification or
//! automation waking the session, `PrompterKind::System`) and a turn a bot
//! started on nobody's behalf are held too, even in the owner's own
//! session. Owner decision, 2026-11-18: a notification-woken turn
//! can carry other people's content (a pull request comment, an email), so
//! it does not spend the owner's installation unasked. The card says so.
//!
//! Before a session's first turn nobody has prompted it. The one thing that
//! runs then is a managed sandbox's own readiness clone, which the harness
//! starts at spawn, before the opening prompt is dispatched. So a managed
//! sandbox (the sandboxed coder bot's session, presenting a token the harness
//! minted for a sandbox it spawns: [`SessionOrigin::ManagedSandbox`]) may
//! fetch before its first turn, and nothing else may use git then: no push from anyone, and no
//! fetch from an external runtime, whose token is minted when it binds,
//! before its first turn is recorded.

use agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus;

use super::*;
use crate::domain::approval::InProcessCall;
use crate::domain::model::{AgentSessionId, GitEndpoint, GitService, SessionGrant, SessionOrigin};
use agent_runtime_protocol::domain::action::AgentActionId;

/// The server slug git approvals are recorded and remembered under.
pub(crate) const GIT_SERVER_SLUG: &str = "github_git";
/// What a person calls it on the approval card.
const GIT_SERVER_NAME: &str = "GitHub (code access)";
/// The approval's tool name for a clone or fetch.
pub(crate) const GIT_FETCH_TOOL: &str = "git_fetch";
/// The approval's tool name for a push.
pub(crate) const GIT_PUSH_TOOL: &str = "git_push";

/// The most turns remembered at once. Past it the memory is cleared, which
/// costs at most one more card in the turns still running.
const MAX_REMEMBERED_TURNS: usize = 4096;

/// One approval per git operation per turn.
///
/// A clone or fetch is several HTTP requests (`info/refs`, then one or more
/// `git-upload-pack` posts), and a push is two (`info/refs`, then
/// `git-receive-pack`). Without this each would post its own card. Keyed by
/// the session, the turn's action id and the operation (fetch or push), so
/// the owner's answer covers the rest of that operation's requests in the
/// same turn and nothing else: a push approved in one turn does not cover a
/// push in the next, and a fetch approval never covers a push. Concurrent
/// requests for the same key wait on the first one's card instead of posting
/// their own. Only an approval is remembered; a refusal is asked again.
///
/// In memory, per replica: a request served by another replica asks again.
#[derive(Default)]
pub(crate) struct GitTurnApprovals {
    turns: std::sync::Mutex<
        std::collections::HashMap<
            (AgentSessionId, AgentActionId, &'static str),
            Arc<tokio::sync::Mutex<bool>>,
        >,
    >,
}

impl GitTurnApprovals {
    /// The slot for `tool` in `session`'s turn `action`. The session's slots
    /// for earlier turns are dropped: they can never be used again.
    pub(crate) fn slot(
        &self,
        session: AgentSessionId,
        action: AgentActionId,
        tool: &'static str,
    ) -> Arc<tokio::sync::Mutex<bool>> {
        let mut turns = self
            .turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        turns.retain(|(held_session, held_action, _), _| {
            *held_session != session || *held_action == action
        });
        if turns.len() >= MAX_REMEMBERED_TURNS {
            turns.clear();
        }
        Arc::clone(turns.entry((session, action, tool)).or_default())
    }
}

/// Whether `endpoint` is part of a push.
pub(super) fn writes(endpoint: &GitEndpoint) -> bool {
    matches!(
        endpoint,
        GitEndpoint::ReceivePack
            | GitEndpoint::InfoRefs {
                service: GitService::ReceivePack
            }
    )
}

impl<Sessions, Credentials, Tokens, Forward, Approvals>
    EgressServiceImpl<Sessions, Credentials, Tokens, Forward, Approvals>
where
    Sessions: SessionAuthority,
    Approvals: OwnerApprovals,
{
    /// `Ok` when this git request may spend the owner's installation, the
    /// refusal otherwise. Called before any token is minted.
    pub(super) async fn authorize_git(
        &self,
        grant: &SessionGrant,
        endpoint: &GitEndpoint,
    ) -> Result<(), EgressError> {
        let push = writes(endpoint);
        let Some(prompter) = &grant.prompter else {
            // The bot id alone is not enough: an external runtime could be
            // bound to the coder bot. The token's origin is the harness's own
            // record that it spawned this sandbox.
            if grant.origin == SessionOrigin::ManagedSandbox
                && grant.agent == bot_id::MACRO_CODER_BOT_ID
                && !push
            {
                return Ok(());
            }
            tracing::info!(
                session = %grant.session,
                push,
                "refusing git before the session's first turn"
            );
            return Err(EgressError::GitNotApproved(
                "git before the session's first turn is only the managed sandbox's own clone",
            ));
        };
        if grant.held_prompter().is_none() {
            // The owner prompted this turn.
            return Ok(());
        }
        let repository = match (&grant.repo, grant.code_project) {
            (Some(repo), _) => repo.to_string(),
            (None, Some(project)) => format!("code project {project}"),
            (None, None) => String::new(),
        };
        let tool = if push { GIT_PUSH_TOOL } else { GIT_FETCH_TOOL };
        // One card per operation per turn; see [`GitTurnApprovals`]. Held
        // for the whole hold, so a concurrent request waits on this card.
        let slot = self.git_turns.slot(grant.session, prompter.action_id, tool);
        let mut approved = slot.lock().await;
        if *approved {
            return Ok(());
        }
        let mut arguments = serde_json::json!({
            "repository": repository,
            "covers": if push {
                "Pushing to any branch or tag of this repository, including force pushes and deletions, for the rest of this turn"
            } else {
                "Reading this repository for the rest of this turn"
            },
        });
        if prompter.acting_user().is_none() {
            // Nobody prompted this turn: say why the owner is asked at all.
            arguments["why"] = serde_json::Value::String(
                "This turn was started by a notification or an automation, not by you, so it \
                 waits for your approval before using your GitHub access."
                    .to_owned(),
            );
        }
        let status = self
            .approvals
            .hold_in_process(InProcessCall {
                session: grant.session,
                owner: grant.owner.clone(),
                prompter: prompter.clone(),
                server_slug: GIT_SERVER_SLUG.to_owned(),
                server_name: GIT_SERVER_NAME.to_owned(),
                tool_name: tool.to_owned(),
                arguments,
                wait: None,
            })
            .await?;
        // The same re-check a held tool call gets: an approval given to a
        // turn that has since ended does not carry over to the next one.
        let current = self.sessions.authorize_session(grant.session).await?;
        if current.prompter != grant.prompter {
            return Err(EgressError::GitNotApproved(
                "the turn that asked for git access ended",
            ));
        }
        match status {
            ToolApprovalStatus::Approved => {
                *approved = true;
                Ok(())
            }
            ToolApprovalStatus::Denied
            | ToolApprovalStatus::Cancelled
            | ToolApprovalStatus::Expired
            | ToolApprovalStatus::Pending => {
                tracing::info!(session = %grant.session, push, ?status, "git access not approved");
                Err(EgressError::GitNotApproved(
                    "the session owner did not approve git access for this turn",
                ))
            }
        }
    }
}
