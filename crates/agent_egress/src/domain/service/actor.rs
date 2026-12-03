//! Resolve each call's explicit actor before credentials or approvals.

use super::*;
use crate::domain::approval::{
    InProcessCall, ProgramAsk, deletes, known_read, program_call_key, refusal, sends_outward,
    waiting_for_approval,
};
use crate::domain::model::{
    AgentSessionId, SessionGrant, SessionOrigin, disconnected_text, not_connected_text,
    tool_error_result, tool_result_response,
};
use crate::domain::sandbox_tools::MacroCatalog;
use agent_session::domain::model::TurnPrompter;
use ai_toolset::actor::{ToolActor, add_actor_schema};
use macro_user_id::user_id::MacroUserIdStr;
use serde_json::{Value, json};
use std::time::Duration;

/// The approval record's slug and name for an outward call on
/// `destination`; `None` for a preview, which reaches nobody.
fn outward_server(grant: &SessionGrant, destination: &McpDestination) -> Option<(String, String)> {
    match destination {
        McpDestination::Macro => Some((MACRO_SERVER_SLUG.to_owned(), brand::brand().name.clone())),
        McpDestination::Connected(slug) => {
            Some((slug.as_str().to_owned(), grant.display_name(slug)))
        }
        McpDestination::Custom(key) => {
            Some((format!("custom-{key}"), "custom MCP server".to_owned()))
        }
        // A teammate's shared server is gated in `shared_exchange`; named
        // as there, so a call that reaches here still asks.
        McpDestination::Shared(key) => {
            Some((format!("shared-{key}"), "shared MCP server".to_owned()))
        }
        McpDestination::Preview => None,
    }
}

/// Preserve the original MCP session/callback capabilities for owner calls.
/// Other-account calls use independently authenticated, actor-keyed sessions.
pub(super) fn owner_call_arguments(
    grant: &SessionGrant,
    request: &Value,
) -> Result<Option<Value>, ai_toolset::actor::ActorError> {
    let prompter = grant
        .prompter
        .as_ref()
        .ok_or(ai_toolset::actor::ActorError::NoActiveTurn)?;
    let (actor, arguments) = ToolActor::take(&request["params"]["arguments"])?;
    let user = actor.resolve(&grant.owner, prompter.acting_user())?;
    Ok((user == &grant.owner).then_some(arguments))
}

impl<Sessions, Credentials, Tokens, Forward, Approvals>
    EgressServiceImpl<Sessions, Credentials, Tokens, Forward, Approvals>
where
    Sessions: SessionAuthority,
    Credentials: McpCredentials,
    Tokens: GithubTokens,
    Forward: Forwarder + 'static,
    Approvals: OwnerApprovals,
{
    #[tracing::instrument(skip_all, err, fields(session_id = %grant.session, ?destination))]
    pub(super) async fn actor_exchange(
        &self,
        token: &SessionToken,
        grant: &SessionGrant,
        destination: &McpDestination,
        mut request: Value,
        requested_catalog: Option<MacroCatalog>,
    ) -> Result<ProxyResponse, EgressError> {
        let id = request["id"].clone();
        let listing = request["method"] == "tools/list";
        let requester = grant.prompter.as_ref().and_then(TurnPrompter::acting_user);
        let public = matches!(destination, McpDestination::Macro)
            && !listing
            && !spends_owner_access(
                MACRO_SERVER_SLUG,
                request["params"]["name"].as_str().unwrap_or_default(),
            );
        // A managed sandbox lists only the direct starter set and its own
        // core of Macro's tools: the full catalog outgrows its model's
        // prompt, and the meta-tools reach the rest. The origin comes from
        // the verified token, never the request.
        let macro_catalog = match destination {
            McpDestination::Macro
                if self.compact_sandbox_catalog
                    && grant.origin == SessionOrigin::ManagedSandbox =>
            {
                Some(MacroCatalog::ManagedSandbox)
            }
            // A client that asked for the runner or direct catalog (an
            // opencode chat runner) is listed it; asking only narrows the
            // listing.
            McpDestination::Macro if self.compact_sandbox_catalog && requested_catalog.is_some() => {
                requested_catalog
            }
            McpDestination::Macro => Some(MacroCatalog::Full),
            McpDestination::Preview
            | McpDestination::Connected(_)
            | McpDestination::Custom(_)
            | McpDestination::Shared(_) => None,
        };
        let (actor, user) = if listing || public {
            // Keep the session owner's configured catalog. Selecting requester
            // changes execution credentials, not which integrations are advertised.
            if public && let Some(arguments) = request["params"]["arguments"].as_object_mut() {
                arguments.remove(ai_toolset::actor::ACTING_AS);
            }
            (ToolActor::Owner, &grant.owner)
        } else {
            let (actor, arguments) = match ToolActor::take(&request["params"]["arguments"]) {
                Ok(selection) => selection,
                Err(error) => return Ok(tool_result_response(id, error.to_string())),
            };
            request["params"]["arguments"] = arguments;
            let user = match actor.resolve(&grant.owner, requester) {
                Ok(user) => user,
                Err(error) => return Ok(tool_result_response(id, error.to_string())),
            };
            (actor, user)
        };
        tracing::info!(session = %grant.session, ?actor, listing, "resolved MCP actor");
        // A delete on Macro's server asks the owner even when the requester
        // runs it as themselves; the owner's own calls are held on the
        // forward path (`SessionGrant::approval_prompter`).
        if !listing
            && matches!(destination, McpDestination::Macro)
            && let Some(prompter) = grant.prompter.as_ref()
            && crate::domain::approval::always_asks(
                MACRO_SERVER_SLUG,
                request["params"]["name"].as_str().unwrap_or_default(),
                &request["params"]["arguments"],
            )
        {
            let tool = request["params"]["name"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let held = self
                .held_answer(
                    grant,
                    InProcessCall {
                        session: grant.session,
                        owner: grant.owner.clone(),
                        prompter: prompter.clone(),
                        server_slug: MACRO_SERVER_SLUG.to_owned(),
                        server_name: brand::brand().name.clone(),
                        tool_name: tool.clone(),
                        arguments: request["params"]["arguments"].clone(),
                        wait: None,
                    },
                )
                .await?;
            if let Some(text) = held {
                return Ok(tool_result_response(id, text));
            }
        }
        // A call that leaves the workspace waits for the card of the person
        // whose account sends it, here the requester's own: their request
        // in chat is not their approval of what the agent wrote.
        if !listing
            && let Some(prompter) = grant.prompter.as_ref()
            && let Some((server_slug, server_name)) = outward_server(grant, destination)
            && sends_outward(
                &server_slug,
                request["params"]["name"].as_str().unwrap_or_default(),
                &request["params"]["arguments"],
            )
        {
            let tool = request["params"]["name"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let held = self
                .held_answer(
                    grant,
                    InProcessCall {
                        session: grant.session,
                        owner: user.clone(),
                        prompter: prompter.clone(),
                        server_slug,
                        server_name,
                        tool_name: tool.clone(),
                        arguments: request["params"]["arguments"].clone(),
                        wait: None,
                    },
                )
                .await?;
            if let Some(text) = held {
                return Ok(tool_result_response(id, text));
            }
        }
        let upstream = match self
            .resolve_upstream(grant, user, destination, listing)
            .await?
        {
            Ok(upstream) => upstream,
            Err(text) => return Ok(tool_result_response(id, text)),
        };
        // The same choice the forward path makes: this deployment's own
        // upstream by kind and configured URL, the guarded transport otherwise.
        let transport = match self.deployment_upstream(destination, upstream.url()) {
            Some(deployment) => Arc::clone(&deployment.actor_mcp),
            None => self
                .actor_mcp
                .clone()
                .ok_or(EgressError::Unauthenticated("actor transport unavailable"))?,
        };
        let session_id = grant.session;
        let acting_user = user.clone();
        if !listing {
            let current = self.sessions.authorize(token).await?;
            if current.prompter != grant.prompter {
                return Ok(tool_result_response(
                    id,
                    "The original turn ended; this tool did not run.".into(),
                ));
            }
        }
        exchange_result(
            transport.as_ref(),
            session_id,
            acting_user,
            upstream,
            request,
            listing,
            macro_catalog,
        )
        .await
    }

    /// The upstream `user`'s connection reaches `destination` through, or the
    /// tool result that says why a call cannot run.
    pub(super) async fn resolve_upstream(
        &self,
        grant: &SessionGrant,
        user: &MacroUserIdStr<'static>,
        destination: &McpDestination,
        listing: bool,
    ) -> Result<Result<UpstreamCall, String>, EgressError> {
        let resolution = match self.credentials.resolve(user, grant.agent, grant.session.as_uuid(), destination).await {
            Ok(resolution) => resolution,
            Err(EgressError::UnknownCustomServer(_)) if !listing => return Ok(Err(
                "This custom MCP server is not connected for the selected actor. Ask them to add or reconnect that server in Agents → Connections. Do not switch accounts unless they requested it.".into())),
            Err(error) => return Err(error),
        };
        Ok(match resolution {
            McpResolution::Connected(call) => Ok(call),
            McpResolution::Unconnected(call) if listing => Ok(call),
            McpResolution::Unconnected(_) => match destination {
                McpDestination::Connected(slug) => {
                    Err(not_connected_text(slug, &grant.display_name(slug)))
                }
                _ => Err("The selected actor has no connection for this tool.".into()),
            },
            McpResolution::Disconnected { call, .. } if listing => Ok(call),
            McpResolution::Disconnected { name, .. } => Err(disconnected_text(&name)),
        })
    }
}

impl<Sessions, Credentials, Tokens, Forward, Approvals> SessionMcpExchange
    for EgressServiceImpl<Sessions, Credentials, Tokens, Forward, Approvals>
where
    Sessions: SessionAuthority,
    Credentials: McpCredentials,
    Tokens: GithubTokens,
    Forward: Forwarder + 'static,
    Approvals: OwnerApprovals,
{
    /// The session's grant, read by id for an in-process caller that has
    /// authorized its own request against the session.
    async fn session_grant(&self, session: AgentSessionId) -> Result<SessionGrant, EgressError> {
        self.sessions.authorize_session(session).await
    }

    /// One `tools/list` or `tools/call` on a connected app or custom server as
    /// `user`; see [`Self::in_process_exchange`].
    async fn exchange_as(
        &self,
        grant: &SessionGrant,
        user: &MacroUserIdStr<'static>,
        destination: &McpDestination,
        request: Value,
    ) -> Result<Value, EgressError> {
        self.in_process_exchange(grant, user, destination, request, None)
            .await
    }

    /// [`Self::exchange_as`], waiting at most `wait` for the owner.
    async fn exchange_within(
        &self,
        grant: &SessionGrant,
        user: &MacroUserIdStr<'static>,
        destination: &McpDestination,
        request: Value,
        wait: Duration,
    ) -> Result<Value, EgressError> {
        self.in_process_exchange(grant, user, destination, request, Some(wait))
            .await
    }

    /// See [`SessionMcpExchange::ask_program_delete`]. A delete, or adding
    /// an outside system, is never covered by a standing approval
    /// (`approval::always_asks`), so `tool` must be one it names.
    async fn ask_program_delete(
        &self,
        grant: &SessionGrant,
        tool: &str,
        arguments: Value,
        wait: Duration,
    ) -> Result<Option<String>, EgressError> {
        if !crate::domain::approval::always_asks(MACRO_SERVER_SLUG, tool, &arguments) {
            return Err(EgressError::Unroutable(format!(
                "{tool} is not a delete; it cannot be asked about as one"
            )));
        }
        let Some(prompter) = grant.prompter.as_ref() else {
            return Ok(Some(
                "There is no active turn authorizing this delete; nothing was deleted.".into(),
            ));
        };
        let owner = grant.owner.email_str();
        let key = program_call_key(prompter.action_id, MACRO_SERVER_SLUG, tool, &arguments);
        let call = InProcessCall {
            session: grant.session,
            owner: grant.owner.clone(),
            prompter: prompter.clone(),
            server_slug: MACRO_SERVER_SLUG.to_owned(),
            server_name: brand::brand().name.clone(),
            tool_name: tool.to_owned(),
            arguments: arguments.clone(),
            wait: Some(wait),
        };
        let answer = match self.approvals.ask_for_program(call, key).await? {
            ProgramAsk::Approved => None,
            ProgramAsk::Waiting => Some(waiting_for_approval(owner, tool, &arguments)),
            ProgramAsk::Refused(status) => refusal(status, owner, tool),
        };
        let current = self.sessions.authorize_session(grant.session).await?;
        if current.prompter != grant.prompter {
            return Ok(Some("The original turn ended; nothing was deleted.".into()));
        }
        Ok(answer)
    }

    /// See [`SessionMcpExchange::ask_program_change`]. Asks only in the
    /// owner's own turn and only when they chose Ask first; a turn somebody
    /// else prompted approved the program as a whole (`ExecuteCode` is held
    /// for the owner there), so its changes are not asked about again.
    async fn ask_program_change(
        &self,
        grant: &SessionGrant,
        tool: &str,
        arguments: Value,
        wait: Duration,
    ) -> Result<Option<String>, EgressError> {
        if deletes(MACRO_SERVER_SLUG, tool, &arguments) {
            return Err(EgressError::Unroutable(format!(
                "{tool} is a delete; it is asked about as one"
            )));
        }
        let Some(prompter) = grant.prompter.as_ref() else {
            return Ok(Some(
                "There is no active turn authorizing this change; nothing was changed.".into(),
            ));
        };
        if !self
            .owner_asks_first(grant, MACRO_SERVER_SLUG, tool, &arguments)
            .await
        {
            return Ok(None);
        }
        let owner = grant.owner.email_str();
        let key = program_call_key(prompter.action_id, MACRO_SERVER_SLUG, tool, &arguments);
        let call = InProcessCall {
            session: grant.session,
            owner: grant.owner.clone(),
            prompter: prompter.clone(),
            server_slug: MACRO_SERVER_SLUG.to_owned(),
            server_name: brand::brand().name.clone(),
            tool_name: tool.to_owned(),
            arguments: arguments.clone(),
            wait: Some(wait),
        };
        let answer = match self.approvals.ask_for_program(call, key).await? {
            ProgramAsk::Approved => None,
            ProgramAsk::Waiting => Some(waiting_for_approval(owner, tool, &arguments)),
            ProgramAsk::Refused(status) => refusal(status, owner, tool),
        };
        let current = self.sessions.authorize_session(grant.session).await?;
        if current.prompter != grant.prompter {
            return Ok(Some("The original turn ended; nothing was changed.".into()));
        }
        Ok(answer)
    }

    /// See [`SessionMcpExchange::ask_program_outward`].
    async fn ask_program_outward(
        &self,
        grant: &SessionGrant,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        arguments: Value,
        wait: Duration,
    ) -> Result<Option<String>, EgressError> {
        if !sends_outward(MACRO_SERVER_SLUG, tool, &arguments) {
            return Err(EgressError::Unroutable(format!(
                "{tool} does not leave the workspace; it cannot be asked about as if it did"
            )));
        }
        let Some(prompter) = grant.prompter.as_ref() else {
            return Ok(Some(NO_TURN.into()));
        };
        let approver = user.email_str();
        let key = program_call_key(prompter.action_id, MACRO_SERVER_SLUG, tool, &arguments);
        let call = InProcessCall {
            session: grant.session,
            owner: user.clone(),
            prompter: prompter.clone(),
            server_slug: MACRO_SERVER_SLUG.to_owned(),
            server_name: brand::brand().name.clone(),
            tool_name: tool.to_owned(),
            arguments: arguments.clone(),
            wait: Some(wait),
        };
        let answer = match self.approvals.ask_for_program(call, key).await? {
            ProgramAsk::Approved => None,
            ProgramAsk::Waiting => Some(waiting_for_approval(approver, tool, &arguments)),
            ProgramAsk::Refused(status) => refusal(status, approver, tool),
        };
        let current = self.sessions.authorize_session(grant.session).await?;
        if current.prompter != grant.prompter {
            return Ok(Some("The original turn ended; nothing was sent.".into()));
        }
        Ok(answer)
    }
}

impl<Sessions, Credentials, Tokens, Forward, Approvals>
    EgressServiceImpl<Sessions, Credentials, Tokens, Forward, Approvals>
where
    Sessions: SessionAuthority,
    Credentials: McpCredentials,
    Tokens: GithubTokens,
    Forward: Forwarder + 'static,
    Approvals: OwnerApprovals,
{
    /// One `tools/list` or `tools/call` on a connected app or custom server as
    /// `user`, for an in-process caller that already settled which account
    /// the call spends and that it may spend it.
    ///
    /// The same credential resolution and independently authenticated
    /// transport as a sandbox's requester call, so an app the account has
    /// not connected, or whose grant died, answers with the same tool result.
    /// Returns the MCP `result` payload. Listing reads the owner's catalog,
    /// as every session's discovery does. `wait` bounds how long a held call
    /// waits for the owner, for a caller stopped at its own time limit.
    #[tracing::instrument(skip_all, err, fields(session_id = %grant.session, ?destination))]
    async fn in_process_exchange(
        &self,
        grant: &SessionGrant,
        user: &MacroUserIdStr<'static>,
        destination: &McpDestination,
        request: Value,
        wait: Option<Duration>,
    ) -> Result<Value, EgressError> {
        if !matches!(
            destination,
            McpDestination::Connected(_) | McpDestination::Custom(_)
        ) {
            return Err(EgressError::Unroutable(
                "only connected apps and custom servers are exchanged here".into(),
            ));
        }
        let listing = request["method"] == "tools/list";
        let user = if listing { &grant.owner } else { user };
        let upstream = match self
            .resolve_upstream(grant, user, destination, listing)
            .await?
        {
            Ok(upstream) => upstream,
            Err(text) => return Ok(tool_error_result(text)),
        };
        if !listing
            && let Some(text) = self
                .hold_owner_call(grant, user, destination, &upstream, &request, wait)
                .await?
        {
            return Ok(tool_error_result(text));
        }
        let transport = self
            .actor_mcp
            .clone()
            .ok_or(EgressError::Unauthenticated("actor transport unavailable"))?;
        match transport
            .exchange(grant.session, user.clone(), upstream, request)
            .await
        {
            Ok(result) => Ok(result),
            Err(error) if !listing => {
                tracing::warn!(?error, "actor MCP exchange failed");
                Ok(tool_error_result(UNKNOWN_OUTCOME.into()))
            }
            Err(error) => Err(error),
        }
    }
}

impl<Sessions, Credentials, Tokens, Forward, Approvals>
    EgressServiceImpl<Sessions, Credentials, Tokens, Forward, Approvals>
where
    Sessions: SessionAuthority,
    Approvals: OwnerApprovals,
{
    /// A call spending the owner's access in a turn somebody else prompted
    /// waits for the owner, one call at a time, the same as a sandbox's
    /// held call: the same approval record, announcement and standing
    /// approvals. So does a write the owner confirms, in any turn. A code
    /// execution's program (`wait` set) asks without waiting. `Some` with
    /// what to tell the model when it may not run.
    /// Hold `call` for its card and say whether it may run: `None` once its
    /// person approved it, else what the agent is told. In a session nobody
    /// attends (a routine's run, a routine draft; `SessionGrant::unattended`)
    /// nobody would answer, so it never waits: it asks as a code execution's
    /// program does, keyed by the exact call in this turn, and answers at
    /// once; an identical call after the card's approval runs once.
    pub(super) async fn held_answer(
        &self,
        grant: &SessionGrant,
        call: InProcessCall,
    ) -> Result<Option<String>, EgressError> {
        let owner = call.owner.email_str().to_owned();
        let tool = call.tool_name.clone();
        if !grant.unattended {
            let status = self.approvals.hold_in_process(call).await?;
            return Ok(refusal(status, &owner, &tool));
        }
        let arguments = call.arguments.clone();
        let key = program_call_key(
            call.prompter.action_id,
            &call.server_slug,
            &tool,
            &arguments,
        );
        Ok(match self.approvals.ask_for_program(call, key).await? {
            ProgramAsk::Approved => None,
            ProgramAsk::Waiting => Some(
                crate::domain::approval::waiting_for_approval_unattended(
                    &owner, &tool, &arguments,
                ),
            ),
            ProgramAsk::Refused(status) => refusal(status, &owner, &tool),
        })
    }

    async fn hold_owner_call(
        &self,
        grant: &SessionGrant,
        user: &MacroUserIdStr<'static>,
        destination: &McpDestination,
        upstream: &UpstreamCall,
        request: &Value,
        wait: Option<Duration>,
    ) -> Result<Option<String>, EgressError> {
        let (server_slug, server_name) = match destination {
            McpDestination::Connected(slug) => (slug.as_str().to_owned(), grant.display_name(slug)),
            McpDestination::Custom(key) => {
                (format!("custom-{key}"), "custom MCP server".to_owned())
            }
            // A shared server's calls go through `shared_exchange`, which
            // answers them itself.
            McpDestination::Macro | McpDestination::Preview | McpDestination::Shared(_) => {
                return Err(EgressError::Unroutable(
                    "only connected apps and custom servers are exchanged here".into(),
                ));
            }
        };
        let tool = request["params"]["name"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        // The requester's own account: only a call that leaves the
        // workspace waits, for the requester's own card.
        let prompter = if *user == grant.owner {
            let ask_first = self
                .owner_asks_first(grant, &server_slug, &tool, &request["params"]["arguments"])
                .await;
            grant.approval_prompter(
                &server_slug,
                &tool,
                &request["params"]["arguments"],
                ask_first,
            )
        } else if sends_outward(&server_slug, &tool, &request["params"]["arguments"]) {
            match grant.prompter.as_ref() {
                Some(prompter) => Some(prompter),
                None => return Ok(Some(NO_TURN.into())),
            }
        } else {
            None
        };
        let Some(prompter) = prompter else {
            return Ok(None);
        };
        let owner = user.email_str();
        let arguments = request["params"]["arguments"].clone();

        // A read on an app the owner already approved a call on in this turn
        // runs without another card; see [`super::app_turns`]. Only a tool we
        // know reads ([`known_read`], exact names) is spared; its own
        // annotations can only make it a write. Only for a connected app,
        // whose tools come through our provider: a custom server is whatever
        // its URL answers, so neither its annotations nor its tool names ever
        // spare a card (`custom_tools_never_skip_a_card`).
        if matches!(destination, McpDestination::Connected(_))
            && !crate::domain::approval::custom_server(&server_slug)
            && self
                .app_turns
                .approved(grant.session, prompter.action_id, &server_slug)
        {
            let annotations = self.tool_annotations(grant, upstream, &tool).await;
            if known_read(&server_slug, &tool, annotations.as_ref()) {
                return Ok(None);
            }
        }

        let call = InProcessCall {
            session: grant.session,
            owner: user.clone(),
            prompter: prompter.clone(),
            server_slug: server_slug.clone(),
            server_name,
            tool_name: tool.clone(),
            arguments: arguments.clone(),
            wait,
        };
        // A code execution's program never waits for a person inside its
        // time limit: its call opens a card and returns, and a rerun of the
        // same call runs once it is approved (`approval::program`).
        let answer = match wait {
            Some(_) => {
                let key = program_call_key(prompter.action_id, &server_slug, &tool, &arguments);
                match self.approvals.ask_for_program(call, key).await? {
                    ProgramAsk::Approved => None,
                    ProgramAsk::Waiting => Some(waiting_for_approval(owner, &tool, &arguments)),
                    ProgramAsk::Refused(status) => refusal(status, owner, &tool),
                }
            }
            None => self.held_answer(grant, call).await?,
        };
        let current = self.sessions.authorize_session(grant.session).await?;
        if current.prompter != grant.prompter {
            return Ok(Some(
                "The original turn ended; this tool did not run.".into(),
            ));
        }
        if answer.is_none() {
            self.app_turns
                .remember(grant.session, prompter.action_id, &server_slug);
        }
        Ok(answer)
    }

    /// `tool`'s MCP annotations (`readOnlyHint`, `destructiveHint`), read
    /// from the app's first page of tools as the owner. `None` when it has
    /// none, or they cannot be read: the caller then judges by name.
    async fn tool_annotations(
        &self,
        grant: &SessionGrant,
        upstream: &UpstreamCall,
        tool: &str,
    ) -> Option<Value> {
        let transport = self.actor_mcp.clone()?;
        let listing = transport
            .exchange(
                grant.session,
                grant.owner.clone(),
                upstream.clone(),
                json!({"jsonrpc": "2.0", "id": 0, "method": "tools/list", "params": {}}),
            )
            .await
            .inspect_err(|error| tracing::warn!(?error, "could not read a tool's annotations"))
            .ok()?;
        listing["tools"]
            .as_array()?
            .iter()
            .find(|listed| listed["name"] == tool)?
            .get("annotations")
            .cloned()
    }
}

/// What a program is told for an outward call with no turn behind it.
const NO_TURN: &str = "There is no active turn authorizing this; nothing was sent.";

/// What a failed call says: it may have run upstream before failing.
const UNKNOWN_OUTCOME: &str = "The selected account's tool could not complete. Its outcome may be unknown; check state before retrying writes.";

async fn exchange_result(
    transport: &dyn crate::domain::ports::ActorMcpTransport,
    session: crate::domain::model::AgentSessionId,
    actor: macro_user_id::user_id::MacroUserIdStr<'static>,
    upstream: UpstreamCall,
    request: Value,
    listing: bool,
    macro_catalog: Option<MacroCatalog>,
) -> Result<ProxyResponse, EgressError> {
    let id = request["id"].clone();
    let mut result = match transport.exchange(session, actor, upstream, request).await {
        Ok(result) => result,
        Err(error) if !listing => {
            tracing::warn!(?error, "actor MCP exchange failed");
            return Ok(tool_result_response(id, UNKNOWN_OUTCOME.into()));
        }
        Err(error) => return Err(error),
    };
    if listing && let Some(tools) = result["tools"].as_array_mut() {
        if let Some(catalog) = macro_catalog {
            catalog.cut(tools);
        }
        tools.retain(|tool| {
            !tool["inputSchema"]["properties"]
                .as_object()
                .is_some_and(|properties| properties.contains_key(ai_toolset::actor::ACTING_AS))
        });
        for tool in &mut *tools {
            if macro_catalog.is_some()
                && !spends_owner_access(
                    MACRO_SERVER_SLUG,
                    tool["name"].as_str().unwrap_or_default(),
                )
            {
                continue;
            }
            if let Some(schema) = tool["inputSchema"].as_object_mut() {
                add_actor_schema(schema);
            }
        }
        // A direct runner or a managed sandbox reaches every other public
        // tool through these, which spend nobody's access themselves:
        // `CallTool` is checked as the tool it names.
        if macro_catalog.is_some_and(MacroCatalog::is_direct) {
            tools.extend(crate::domain::direct_tools::meta_tool_definitions());
        }
    }
    let body = serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": id, "result": result}))
        .map_err(|error| EgressError::Internal(rootcause::report!(error).into()))?;
    let mut response = ProxyResponse::new(full_body(body.into()));
    response.headers_mut().insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/json"),
    );
    Ok(response)
}
