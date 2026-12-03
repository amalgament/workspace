//! [`NativeToolGate`] over the egress proxy's approvals.
//!
//! Native calls resolve their explicit account choice just like sandbox MCP
//! tool calls. A choice that differs from the verified requester waits for
//! owner approval, using the same session approval record. In a turn nobody
//! attends (`AgentSession::is_unattended`: a routine's run, a routine
//! draft) a call that needs a card does not wait for it and opens no
//! session card: it is held for its person outside the turn
//! ([`UnattendedHolds`], the harness's held actions), answers at once, and
//! runs once when they approve it, after the turn too.

use std::pin::Pin;
use std::sync::Arc;

use agent_egress::domain::approval::{
    InProcessCall, MACRO_SERVER_SLUG, OwnerApprovals, ToolApprovalService, WEB_TOOLS, always_asks,
    changes_things, refusal, sends_outward, spends_owner_access,
};
use agent_egress::domain::ports::{
    OwnerAskFirst, ToolApprovalAnnouncer, ToolApprovalSignals, ToolApprovalStore,
};
use agent_session::domain::model::AgentSessionId;
use agent_session::domain::ports::AgentSessionRepo;

use crate::domain::tool_gate::{
    NativeToolGate, NativeToolVerdict, UnattendedCall, UnattendedHolds, UnattendedVerdict,
};

/// What the model hears when an unattended call cannot be held for its
/// person here.
const NO_HOLDS: &str = "This did not run: it needs the person's approval, and that cannot be \
    asked for from here. Tell the person what you wanted to do, and do not try it another way.";

#[cfg(test)]
mod test;

/// What the model hears when the gate itself could not decide.
const UNDECIDED: &str = "This tool did not run: whether it may run in this turn could not be \
    checked. Tell the person who asked, and do not try to do the same thing another way.";

/// What the model hears when an ExecuteCode call names a turn other than the
/// active one (a stale call, or a missing or made-up turn_id). It says where
/// this turn's id is, never what it is, so a stale call is not rewritten
/// into this turn by the refusal itself.
const STALE_TURN: &str = "ExecuteCode did not run: its turn_id is not the turn_id of the \
    message you are answering, so nothing was done. If this call is for the latest message, \
    copy the turn_id from the <current_turn> block at the top of that message exactly and \
    call ExecuteCode again. Never use a turn_id of zeros or one from an earlier message.";

/// Resolve native actors and hold calls that need owner approval.
pub struct OwnerApprovalGate<Sessions, Store, Signals, Announcer> {
    sessions: Sessions,
    approvals: Arc<ToolApprovalService<Store, Signals, Announcer>>,
    /// Each owner's Ask first choice; `None` asks nobody in their own turn
    /// beyond deletes.
    ask_first: Option<Arc<dyn OwnerAskFirst>>,
    /// Where an unattended turn's call waits for its person; `None` refuses
    /// such a call.
    unattended: Option<Arc<dyn UnattendedHolds>>,
}

impl<Sessions, Store, Signals, Announcer> OwnerApprovalGate<Sessions, Store, Signals, Announcer> {
    /// Gate over `sessions`' rows and `approvals`.
    pub fn new(
        sessions: Sessions,
        approvals: Arc<ToolApprovalService<Store, Signals, Announcer>>,
    ) -> Self {
        Self {
            sessions,
            approvals,
            ask_first: None,
            unattended: None,
        }
    }

    /// Hold an unattended turn's calls that need a card with `holds`, which
    /// keeps them past the turn and runs each once its person approves it.
    #[must_use]
    pub fn with_unattended_holds(mut self, holds: Arc<dyn UnattendedHolds>) -> Self {
        self.unattended = Some(holds);
        self
    }

    /// Read each owner's Ask first choice from `settings`: in a turn the
    /// owner prompted, a call that changes things waits for their card
    /// unless they turned Ask first off (owner decision, 2026-11-20).
    #[must_use]
    pub fn with_ask_first(mut self, settings: Arc<dyn OwnerAskFirst>) -> Self {
        self.ask_first = Some(settings);
        self
    }

    /// Whether `owner` chose Ask first. A choice that cannot be read asks.
    async fn owner_asks_first(
        &self,
        owner: &macro_user_id::user_id::MacroUserIdStr<'static>,
    ) -> bool {
        let Some(settings) = &self.ask_first else {
            return false;
        };
        settings
            .asks_first(owner)
            .await
            .inspect_err(|error| {
                tracing::warn!(error = ?error, "could not read Ask first; asking");
            })
            .unwrap_or(true)
    }
}

impl<Sessions, Store, Signals, Announcer> OwnerApprovalGate<Sessions, Store, Signals, Announcer>
where
    Sessions: AgentSessionRepo,
    Store: ToolApprovalStore,
    Signals: ToolApprovalSignals,
    Announcer: ToolApprovalAnnouncer,
{
    async fn decide(
        &self,
        session: AgentSessionId,
        tool: &str,
        arguments: &serde_json::Value,
    ) -> anyhow::Result<NativeToolVerdict> {
        if !spends_owner_access(MACRO_SERVER_SLUG, tool) {
            // The open web uses nobody's access but carries whatever is in
            // its URL or query out of the workspace: its card is the
            // owner's, whose data it could carry.
            if WEB_TOOLS.contains(&tool) {
                return self.hold_web(session, tool, arguments).await;
            }
            return Ok(NativeToolVerdict::Run);
        }
        let row = self.sessions.get(session).await?;
        let Some(owner) = row.owner_id.as_user().cloned() else {
            return Ok(NativeToolVerdict::Refuse(UNDECIDED.to_owned()));
        };
        let prompter = self.sessions.turn_prompter(session).await?;
        if prompter.is_none() {
            return Ok(NativeToolVerdict::Refuse(
                "There is no active turn authorizing this tool; nothing was done.".into(),
            ));
        }
        if tool == "ExecuteCode"
            && arguments.get("turn_id").and_then(serde_json::Value::as_str)
                != prompter
                    .as_ref()
                    .map(|turn| turn.action_id.to_string())
                    .as_deref()
        {
            return Ok(NativeToolVerdict::Refuse(STALE_TURN.into()));
        }
        let (actor, _) = match ai_toolset::actor::ToolActor::take(arguments) {
            Ok(selection) => selection,
            Err(error) => return Ok(NativeToolVerdict::Refuse(error.to_string())),
        };
        let user = match actor.resolve(
            &owner,
            prompter.as_ref().and_then(|turn| turn.acting_user()),
        ) {
            Ok(user) => user.clone(),
            Err(error) => return Ok(NativeToolVerdict::Refuse(error.to_string())),
        };
        tracing::info!(%session, tool, ?actor, "resolved tool actor");
        // A delete always waits for the owner's card, in their own turn too
        // (owner decision, 2026-11-19): the model never decides a request
        // already covered it. So does adding an outside system (a custom
        // MCP server), whose card shows the exact address.
        let deleting = always_asks(MACRO_SERVER_SLUG, tool, arguments);
        // Anything that leaves the workspace waits for a card in every turn,
        // the owner's own included and whatever Ask first says (owner
        // decision, 2026-11-25): text in something the agent read must
        // never be able to send email on the owner's behalf.
        let outward = sends_outward(MACRO_SERVER_SLUG, tool, arguments);
        // Ask first (owner decision, 2026-11-20): in the owner's own turn, a
        // call that changes things waits for their card unless they turned
        // it off. A turn somebody else prompted keeps the hold below.
        let owners_own_turn =
            prompter.as_ref().and_then(|turn| turn.acting_user()) == Some(&owner) && user == owner;
        let asking_first = !deleting
            && !outward
            && owners_own_turn
            && changes_things(MACRO_SERVER_SLUG, tool, arguments)
            && self.owner_asks_first(&owner).await;
        let Some(prompter) = prompter.filter(|prompter| {
            deleting || outward || asking_first || prompter.acting_user() != Some(&user)
        }) else {
            return Ok(NativeToolVerdict::RunAs(user));
        };
        // Whose card it is: the owner's, whose access the call spends,
        // except for an outward call the requester makes as themselves,
        // which is theirs to approve.
        let approver = if outward && prompter.acting_user() == Some(&user) {
            user.clone()
        } else {
            owner.clone()
        };
        if row.is_unattended() {
            return Ok(
                match self
                    .hold_unattended(session, &approver, &user, tool, arguments)
                    .await
                {
                    // Its person approved this exact call already.
                    None => NativeToolVerdict::RunApproved(user),
                    Some(text) => NativeToolVerdict::Refuse(text),
                },
            );
        }
        let original_turn = prompter.clone();
        let status = self
            .approvals
            .hold_in_process(InProcessCall {
                session,
                owner: approver.clone(),
                prompter,
                server_slug: MACRO_SERVER_SLUG.to_owned(),
                server_name: brand::brand().name.clone(),
                tool_name: tool.to_owned(),
                arguments: arguments.clone(),
                wait: None,
            })
            .await?;
        if self.sessions.turn_prompter(session).await?.as_ref() != Some(&original_turn) {
            return Ok(NativeToolVerdict::Refuse(
                "The original turn ended; this tool did not run.".into(),
            ));
        }
        Ok(match refusal(status, approver.email_str(), tool) {
            // A person approved this exact call on its card.
            None => NativeToolVerdict::RunApproved(user),
            Some(text) => NativeToolVerdict::Refuse(text),
        })
    }

    /// Hold a call made in a turn nobody attends (a routine's run, a routine
    /// draft) for `approver` outside the turn, through [`UnattendedHolds`]:
    /// it opens no session card, never waits, and outlives the turn; the
    /// call runs once when its person approves it. Only a call that runs as
    /// its approver is held: one spending somebody else's access waits for a
    /// turn that person attends. `None` when the call may run now; otherwise
    /// what the model is told.
    async fn hold_unattended(
        &self,
        session: AgentSessionId,
        approver: &macro_user_id::user_id::MacroUserIdStr<'static>,
        runs_as: &macro_user_id::user_id::MacroUserIdStr<'static>,
        tool: &str,
        arguments: &serde_json::Value,
    ) -> Option<String> {
        if approver != runs_as {
            return Some(format!(
                "This did not run: it uses {}'s access and needs {}'s approval, which nobody \
                 can give while this runs. Tell the person what you wanted to do, and do not \
                 try it another way.",
                runs_as.email_str(),
                approver.email_str()
            ));
        }
        let Some(holds) = &self.unattended else {
            return Some(NO_HOLDS.to_owned());
        };
        // Held without the actor choice: it runs as its approver.
        let arguments = ai_toolset::actor::ToolActor::take(arguments)
            .map(|(_, cleaned)| cleaned)
            .unwrap_or_else(|_| arguments.clone());
        tracing::info!(%session, tool, "holding an unattended turn's call for its person");
        match holds
            .hold(UnattendedCall {
                session,
                user: approver,
                tool,
                arguments: &arguments,
            })
            .await
        {
            UnattendedVerdict::Run => None,
            UnattendedVerdict::NotRun(text) => Some(text),
        }
    }
}

impl<Sessions, Store, Signals, Announcer> OwnerApprovalGate<Sessions, Store, Signals, Announcer>
where
    Sessions: AgentSessionRepo,
    Store: ToolApprovalStore,
    Signals: ToolApprovalSignals,
    Announcer: ToolApprovalAnnouncer,
{
    /// A web fetch or search waits for the session owner's card in every
    /// turn: it runs only on their approval of this exact call.
    async fn hold_web(
        &self,
        session: AgentSessionId,
        tool: &str,
        arguments: &serde_json::Value,
    ) -> anyhow::Result<NativeToolVerdict> {
        let row = self.sessions.get(session).await?;
        let Some(owner) = row.owner_id.as_user().cloned() else {
            return Ok(NativeToolVerdict::Refuse(UNDECIDED.to_owned()));
        };
        let Some(prompter) = self.sessions.turn_prompter(session).await? else {
            return Ok(NativeToolVerdict::Refuse(
                "There is no active turn authorizing this tool; nothing was done.".into(),
            ));
        };
        if row.is_unattended() {
            return Ok(
                match self
                    .hold_unattended(session, &owner, &owner, tool, arguments)
                    .await
                {
                    None => NativeToolVerdict::Run,
                    Some(text) => NativeToolVerdict::Refuse(text),
                },
            );
        }
        let original_turn = prompter.clone();
        let status = self
            .approvals
            .hold_in_process(InProcessCall {
                session,
                owner: owner.clone(),
                prompter,
                server_slug: MACRO_SERVER_SLUG.to_owned(),
                server_name: brand::brand().name.clone(),
                tool_name: tool.to_owned(),
                arguments: arguments.clone(),
                wait: None,
            })
            .await?;
        if self.sessions.turn_prompter(session).await?.as_ref() != Some(&original_turn) {
            return Ok(NativeToolVerdict::Refuse(
                "The original turn ended; this tool did not run.".into(),
            ));
        }
        Ok(match refusal(status, owner.email_str(), tool) {
            None => NativeToolVerdict::Run,
            Some(text) => NativeToolVerdict::Refuse(text),
        })
    }
}

impl<Sessions, Store, Signals, Announcer> NativeToolGate
    for OwnerApprovalGate<Sessions, Store, Signals, Announcer>
where
    Sessions: AgentSessionRepo,
    Store: ToolApprovalStore,
    Signals: ToolApprovalSignals,
    Announcer: ToolApprovalAnnouncer,
{
    fn check<'a>(
        &'a self,
        session: AgentSessionId,
        tool: &'a str,
        arguments: &'a serde_json::Value,
    ) -> Pin<Box<dyn Future<Output = NativeToolVerdict> + Send + 'a>> {
        Box::pin(async move {
            self.decide(session, tool, arguments)
                .await
                .unwrap_or_else(|error| {
                    tracing::error!(error = ?error, %session, tool, "could not gate a native tool call");
                    NativeToolVerdict::Refuse(UNDECIDED.to_owned())
                })
        })
    }

    /// The egress proxy holds remote MCP calls for the owner itself.
    fn refuse_remote_mcp<'a>(
        &'a self,
        _session: AgentSessionId,
        _tool: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async { None })
    }
}
