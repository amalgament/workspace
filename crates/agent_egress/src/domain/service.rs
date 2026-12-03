//! The service itself: verify, resolve, stamp, forward.

use std::sync::Arc;

use http::header::AUTHORIZATION;
use http::{Method, Uri};
use http_body_util::{BodyExt, Full};

use crate::domain::approval::{
    HeldCall, MACRO_SERVER_SLUG, OwnerApprovals, RefuseHeldCalls, ToolsCall, spends_owner_access,
};
use crate::domain::error::EgressError;
use crate::domain::model::{
    EgressTarget, MAX_MCP_REQUEST_BYTES, MAX_MODEL_REQUEST_BYTES, McpDestination, McpResolution,
    ModelPayer, ProxyRequest, ProxyResponse, SessionToken, TOOLS_CALL_METHOD, UpstreamCall,
    disconnected_tool_result, ensure_method_allowed, not_connected_tool_result, peek_json_rpc,
    sanitize_request_headers, sanitize_response_headers,
};
use crate::domain::observed_body::{ObservedBody, StreamIdentity};
use crate::domain::ports::{
    Forwarder, GithubTokens, McpCredentials, MeteredModels, OutsideAdmit, SessionAuthority,
};

#[cfg(test)]
mod test;

/// Proxy one request on a sandbox's behalf.
pub trait EgressService: Send + Sync {
    /// Verify `token`, resolve `target` against the session owner's own
    /// connections, and pass `request` through with the upstream credential
    /// stamped on in place of the sandbox's.
    fn proxy(
        &self,
        token: &SessionToken,
        target: EgressTarget,
        request: ProxyRequest,
    ) -> impl Future<Output = Result<ProxyResponse, EgressError>> + Send;

    /// Whether the metered model route is served at all. `false` (the
    /// default) and the router does not mount it, so it answers exactly as
    /// an unknown path does.
    fn serves_models(&self) -> bool {
        false
    }

    /// Verify `token` and send `request`, an Anthropic Messages request, to
    /// the model gateway, metered and charged to the session's owner. Off
    /// unless the service was given metered models: then nothing is served
    /// at the route.
    fn proxy_model(
        &self,
        token: &SessionToken,
        request: ProxyRequest,
    ) -> impl Future<Output = Result<ProxyResponse, EgressError>> + Send {
        let _ = (token, request);
        async { Err(EgressError::Unroutable("the model route is off".to_owned())) }
    }
}

/// MCP exchanges for an in-process caller, such as a code execution's
/// connected-app route, that authorized its request against the session
/// itself rather than presenting the session's token.
pub trait SessionMcpExchange: Send + Sync {
    /// The session's grant, read by id. Refuses a closed session.
    fn session_grant(
        &self,
        session: crate::domain::model::AgentSessionId,
    ) -> impl Future<Output = Result<crate::domain::model::SessionGrant, EgressError>> + Send;

    /// One `tools/list` or `tools/call` on a connected app or custom server
    /// as `user`, an account the caller already settled the call may spend.
    /// Returns the MCP `result` payload.
    fn exchange_as(
        &self,
        grant: &crate::domain::model::SessionGrant,
        user: &macro_user_id::user_id::MacroUserIdStr<'static>,
        destination: &McpDestination,
        request: serde_json::Value,
    ) -> impl Future<Output = Result<serde_json::Value, EgressError>> + Send;

    /// [`Self::exchange_as`] for a caller that can wait at most `wait` for
    /// the owner's approval: a code execution's program, which is stopped at
    /// its own time limit. A call still unapproved by then expires and says
    /// so, rather than dying with the program.
    fn exchange_within(
        &self,
        grant: &crate::domain::model::SessionGrant,
        user: &macro_user_id::user_id::MacroUserIdStr<'static>,
        destination: &McpDestination,
        request: serde_json::Value,
        wait: std::time::Duration,
    ) -> impl Future<Output = Result<serde_json::Value, EgressError>> + Send;

    /// Ask the owner about a delete a code execution's program wants to make
    /// on Macro (`tool` names it on the card, `arguments` say what it
    /// deletes), the way a program's connected-app call asks
    /// (`approval::program`): a card keyed by the exact call in this turn,
    /// waiting at most `wait`. `None` when the owner approved this exact
    /// delete; otherwise what the program is told instead.
    fn ask_program_delete(
        &self,
        grant: &crate::domain::model::SessionGrant,
        tool: &str,
        arguments: serde_json::Value,
        wait: std::time::Duration,
    ) -> impl Future<Output = Result<Option<String>, EgressError>> + Send;

    /// Ask the owner, when their Ask first applies (their own turn, their
    /// choice on, `tool` changes things), about the changes a code
    /// execution's program wants to make on Macro: one card for the
    /// program (`arguments` name it), keyed by the exact call in this turn
    /// as [`Self::ask_program_delete`] is. `None` when the owner approved it
    /// or is not asked; otherwise what the program is told instead. Never
    /// for a delete, which asks through [`Self::ask_program_delete`].
    fn ask_program_change(
        &self,
        grant: &crate::domain::model::SessionGrant,
        tool: &str,
        arguments: serde_json::Value,
        wait: std::time::Duration,
    ) -> impl Future<Output = Result<Option<String>, EgressError>> + Send;

    /// Ask `user`, whose account would send it, about a call a code
    /// execution's program wants to make on Macro that leaves the workspace
    /// (`tool` with `arguments`, as
    /// [`sends_outward`](crate::domain::approval::sends_outward) names it):
    /// a card keyed by the exact call in this turn, in every turn, whatever
    /// approved the program and whatever Ask first says, never covered by a
    /// standing approval. `None` only when `user` approved this exact call
    /// on its card; otherwise what the program is told instead.
    fn ask_program_outward(
        &self,
        grant: &crate::domain::model::SessionGrant,
        user: &macro_user_id::user_id::MacroUserIdStr<'static>,
        tool: &str,
        arguments: serde_json::Value,
        wait: std::time::Duration,
    ) -> impl Future<Output = Result<Option<String>, EgressError>> + Send;
}

/// What the agent hears for an outward call made before any turn.
const NO_TURN_OUTWARD: &str = "This did not run: it would reach outside the workspace, and no \
    one is here to approve it. Ask in a turn the person starts, and do not try another way.";

/// The service, over its ports.
///
/// Held tool calls are refused until [`Self::with_owner_approvals`] says how
/// to ask the owner, so a proxy wired without approvals fails closed.
pub struct EgressServiceImpl<Sessions, Credentials, Tokens, Forward, Approvals = RefuseHeldCalls> {
    sessions: Arc<Sessions>,
    credentials: Credentials,
    tokens: Tokens,
    forward: Arc<Forward>,
    preview_mcp: Option<(url::Url, bool)>,
    approvals: Approvals,
    actor_mcp: Option<Arc<dyn crate::domain::ports::ActorMcpTransport>>,
    outside_actions: Option<Arc<dyn crate::domain::ports::OutsideActions>>,
    send_check: Option<Arc<dyn crate::domain::ports::SendCheck>>,
    deployment: Option<DeploymentUpstreams<Forward>>,
    /// Sandbox model calls; `None` serves nothing at the model route.
    models: Option<Arc<dyn MeteredModels>>,
    /// Git approvals given in each running turn; see
    /// [`git_access::GitTurnApprovals`].
    git_turns: Arc<git_access::GitTurnApprovals>,
    /// Connected apps the owner approved a call on in each running turn;
    /// see [`app_turns::AppTurnApprovals`].
    app_turns: Arc<app_turns::AppTurnApprovals>,
    /// The tools a direct runner had described in each running turn; see
    /// [`direct::DescribedTools`].
    described: Arc<direct::DescribedTools>,
    /// Read access to code projects; `None` refuses git for a session that
    /// works on one.
    code_projects: Option<Arc<dyn crate::domain::ports::CodeProjectGit>>,
    /// Whether a managed sandbox's listing of Macro's server is the direct
    /// one ([`crate::domain::sandbox_tools::MacroCatalog::ManagedSandbox`]); see
    /// [`Self::with_compact_sandbox_catalog`].
    compact_sandbox_catalog: bool,
    /// Each owner's Ask first choice; `None` asks nobody in their own turn
    /// beyond the deletes and confirmed writes that always ask. See
    /// [`Self::with_ask_first`].
    ask_first: Option<Arc<dyn crate::domain::ports::OwnerAskFirst>>,
    /// Custom MCP servers teammates shared; `None` refuses every
    /// `/mcp-shared` request.
    shared_servers: Option<Arc<dyn crate::domain::ports::SharedServers>>,
}

/// Transports for the upstreams this deployment's own configuration names:
/// Macro's MCP server and the preview gateway. On a self-hosted stack those
/// sit on the private network, which the transports for servers a person or
/// an integration supplied must refuse.
struct DeploymentUpstreams<Forward> {
    /// Where the composition root put Macro's own MCP server.
    macro_mcp: url::Url,
    forward: Arc<Forward>,
    actor_mcp: Arc<dyn crate::domain::ports::ActorMcpTransport>,
}

impl<Sessions, Credentials, Tokens, Forward>
    EgressServiceImpl<Sessions, Credentials, Tokens, Forward>
where
    Sessions: SessionAuthority,
    Credentials: McpCredentials,
    Tokens: GithubTokens,
    Forward: Forwarder,
{
    /// Configure the fixed internal preview MCP destination. Cleartext is local-only.
    pub fn with_preview_mcp(
        mut self,
        url: url::Url,
        local_cleartext: bool,
    ) -> Result<Self, EgressError> {
        if !local_cleartext {
            crate::domain::model::UpstreamCall::bearer(
                url.clone(),
                crate::domain::model::BearerToken::new("validation"),
            )?;
        }
        self.preview_mcp = Some((url, local_cleartext));
        Ok(self)
    }

    /// Build the service over its adapters.
    pub fn new(
        sessions: Sessions,
        credentials: Credentials,
        tokens: Tokens,
        forward: Forward,
    ) -> Self {
        Self {
            sessions: Arc::new(sessions),
            credentials,
            tokens,
            forward: Arc::new(forward),
            preview_mcp: None,
            approvals: RefuseHeldCalls,
            actor_mcp: None,
            outside_actions: None,
            send_check: None,
            deployment: None,
            models: None,
            git_turns: Arc::default(),
            app_turns: Arc::default(),
            described: Arc::default(),
            code_projects: None,
            compact_sandbox_catalog: false,
            ask_first: None,
            shared_servers: None,
        }
    }
}

impl<Sessions, Credentials, Tokens, Forward, Approvals>
    EgressServiceImpl<Sessions, Credentials, Tokens, Forward, Approvals>
{
    /// Enable explicit actor selection for model-facing MCP tools.
    pub fn with_actor_mcp(
        mut self,
        transport: Arc<dyn crate::domain::ports::ActorMcpTransport>,
    ) -> Self {
        self.actor_mcp = Some(transport);
        self
    }

    /// Reach this deployment's own upstreams, Macro's MCP server at
    /// `macro_mcp` and the preview gateway given to
    /// [`Self::with_preview_mcp`], through `forward` and `actor_mcp` instead
    /// of the transports every other destination uses.
    ///
    /// The composition root builds these two without the public-address
    /// rule, so `macro_mcp` must come from process configuration and never
    /// from a request or a stored row. Without this call those upstreams go
    /// through the same transports as everything else.
    pub fn with_deployment_upstreams(
        mut self,
        macro_mcp: url::Url,
        forward: Forward,
        actor_mcp: Arc<dyn crate::domain::ports::ActorMcpTransport>,
    ) -> Self {
        self.deployment = Some(DeploymentUpstreams {
            macro_mcp,
            forward: Arc::new(forward),
            actor_mcp,
        });
        self
    }

    /// The deployment transports, only when `destination` is one of the two
    /// kinds configuration addresses and `url` is exactly the URL
    /// configuration gave for it. The kind comes from the route's own
    /// handler and the URL from the resolved call; nothing in a request's
    /// URL, headers or body is read here. A connected app or a custom
    /// server never qualifies, whatever its URL.
    fn deployment_upstream(
        &self,
        destination: &McpDestination,
        url: &url::Url,
    ) -> Option<&DeploymentUpstreams<Forward>> {
        let deployment = self.deployment.as_ref()?;
        let configured = match destination {
            McpDestination::Macro => &deployment.macro_mcp,
            McpDestination::Preview => &self.preview_mcp.as_ref()?.0,
            McpDestination::Connected(_)
            | McpDestination::Custom(_)
            | McpDestination::Shared(_) => return None,
        };
        (configured == url).then_some(deployment)
    }

    /// Meter tool calls to apps connected through our Composio or Pipedream
    /// account as outside actions (owner decision 2026-11-10). Without it,
    /// nothing is metered.
    pub fn with_outside_actions(
        mut self,
        meter: Option<Arc<dyn crate::domain::ports::OutsideActions>>,
    ) -> Self {
        self.outside_actions = meter;
        self
    }

    /// Serve custom MCP servers teammates shared, each call passing the
    /// share gate behind `shared`. Without it, and without the actor
    /// transport, the shared route refuses every call.
    pub fn with_shared_servers(
        mut self,
        shared: Arc<dyn crate::domain::ports::SharedServers>,
    ) -> Self {
        self.shared_servers = Some(shared);
        self
    }

    /// Check every connected-app tool call for do-not-contact before it is
    /// sent, whether or not outside actions are metered.
    pub fn with_send_check(mut self, check: Arc<dyn crate::domain::ports::SendCheck>) -> Self {
        self.send_check = Some(check);
        self
    }

    /// Serve sandbox model calls through `models`, charged to each session's
    /// owner. With `None` (the default) the model route answers 404.
    pub fn with_metered_models(mut self, models: Option<Arc<dyn MeteredModels>>) -> Self {
        self.models = models;
        self
    }

    /// Serve git for sessions that work on a code project through
    /// `code_projects`: fetch only, in the owner's team only. Without it
    /// (the default) such a session's git is refused.
    pub fn with_code_project_git(
        mut self,
        code_projects: Option<Arc<dyn crate::domain::ports::CodeProjectGit>>,
    ) -> Self {
        self.code_projects = code_projects;
        self
    }

    /// List a managed sandbox (a token minted
    /// [`crate::domain::model::SessionOrigin::ManagedSandbox`]) direct tools
    /// when `compact` is true: the direct starter set, its own core of
    /// Macro's tools and the meta-tools, which reach every other tool and
    /// are answered here. Without it a sandbox keeps the full listing. Every
    /// other token keeps the full listing either way unless it asks for a
    /// compact one, and every `tools/call` is checked as the tool it names.
    pub fn with_compact_sandbox_catalog(mut self, compact: bool) -> Self {
        self.compact_sandbox_catalog = compact;
        self
    }

    /// Hold the tool calls of turns somebody other than the owner prompted
    /// with `approvals`.
    pub fn with_owner_approvals<Next>(
        self,
        approvals: Next,
    ) -> EgressServiceImpl<Sessions, Credentials, Tokens, Forward, Next> {
        EgressServiceImpl {
            sessions: self.sessions,
            credentials: self.credentials,
            tokens: self.tokens,
            forward: self.forward,
            preview_mcp: self.preview_mcp,
            approvals,
            actor_mcp: self.actor_mcp,
            outside_actions: self.outside_actions,
            send_check: self.send_check,
            deployment: self.deployment,
            models: self.models,
            git_turns: self.git_turns,
            app_turns: self.app_turns,
            described: self.described,
            code_projects: self.code_projects,
            compact_sandbox_catalog: self.compact_sandbox_catalog,
            ask_first: self.ask_first,
            shared_servers: self.shared_servers,
        }
    }

    /// Read each owner's Ask first choice from `settings`: in a turn the
    /// owner prompted, a call that changes things waits for their card
    /// unless they turned Ask first off (owner decision, 2026-11-20).
    pub fn with_ask_first(
        mut self,
        settings: Arc<dyn crate::domain::ports::OwnerAskFirst>,
    ) -> Self {
        self.ask_first = Some(settings);
        self
    }

    /// Whether `grant`'s owner is asked before `tool` on `server_slug` runs
    /// in their own turn, by their Ask first choice. Read only for a call
    /// that changes things in the owner's own turn; a choice that cannot be
    /// read asks.
    async fn owner_asks_first(
        &self,
        grant: &crate::domain::model::SessionGrant,
        server_slug: &str,
        tool: &str,
        arguments: &serde_json::Value,
    ) -> bool {
        let Some(settings) = &self.ask_first else {
            return false;
        };
        if !grant.ask_first_applies(server_slug, tool, arguments) {
            return false;
        }
        settings
            .asks_first(&grant.owner)
            .await
            .inspect_err(|error| {
                tracing::warn!(error = ?error, session = %grant.session, "could not read Ask first; asking");
            })
            .unwrap_or(true)
    }
}

impl<Sessions, Credentials, Tokens, Forward, Approvals> EgressService
    for EgressServiceImpl<Sessions, Credentials, Tokens, Forward, Approvals>
where
    Sessions: SessionAuthority + 'static,
    Credentials: McpCredentials,
    Tokens: GithubTokens,
    Forward: Forwarder + 'static,
    Approvals: OwnerApprovals,
{
    fn serves_models(&self) -> bool {
        self.models.is_some()
    }

    #[tracing::instrument(skip_all, fields(
        destination = ?target,
        method = %request.method(),
        session = tracing::field::Empty,
        owner = tracing::field::Empty,
        upstream_status = tracing::field::Empty,
    ))]
    async fn proxy(
        &self,
        token: &SessionToken,
        target: EgressTarget,
        request: ProxyRequest,
    ) -> Result<ProxyResponse, EgressError> {
        self.metered(token, target, request)
            .await
            .inspect_err(log_proxy_error)
    }

    #[tracing::instrument(skip_all, fields(session = tracing::field::Empty, turn = tracing::field::Empty))]
    async fn proxy_model(
        &self,
        token: &SessionToken,
        request: ProxyRequest,
    ) -> Result<ProxyResponse, EgressError> {
        let Some(models) = &self.models else {
            return Err(EgressError::Unroutable("the model route is off".to_owned()));
        };
        self.model_call(models.as_ref(), token, request)
            .await
            .inspect_err(log_proxy_error)
    }
}

impl<Sessions, Credentials, Tokens, Forward, Approvals>
    EgressServiceImpl<Sessions, Credentials, Tokens, Forward, Approvals>
where
    Sessions: SessionAuthority + 'static,
{
    /// One sandbox model call. The payer is the session's owner, from the
    /// grant the token resolved to; the request's headers are dropped here
    /// and only its body goes on.
    async fn model_call(
        &self,
        models: &dyn MeteredModels,
        token: &SessionToken,
        request: ProxyRequest,
    ) -> Result<ProxyResponse, EgressError> {
        let grant = self.sessions.authorize(token).await?;
        tracing::Span::current().record("session", tracing::field::display(&grant.session));
        // A non-billable session's AI is never charged to its owner, so its
        // model calls are refused before anything is read, reserved or sent.
        if !grant.billing.is_billable() {
            return Err(EgressError::ModelNotBillable);
        }
        if *request.method() != Method::POST {
            return Err(EgressError::MethodNotAllowed(request.method().clone()));
        }
        let (_parts, body) = read_body(request, MAX_MODEL_REQUEST_BYTES).await?;
        let model = requested_model(&body)?;
        if !models.offers(&model) {
            return Err(EgressError::ModelNotOffered(model));
        }
        // The payer is the grant's owner, whatever the request claims, and
        // the turn is the grant's running one.
        let turn = grant.prompter.as_ref().map(|prompter| prompter.action_id);
        if let Some(turn) = &turn {
            tracing::Span::current().record("turn", tracing::field::display(turn));
        }
        let payer = ModelPayer {
            session: grant.session,
            owner: grant.owner,
            turn,
        };
        models.forward(&payer, body).await
    }
}

/// The model an Anthropic Messages request names.
fn requested_model(body: &[u8]) -> Result<String, EgressError> {
    let request: serde_json::Value = serde_json::from_slice(body)
        .map_err(|_| EgressError::ModelRequestRefused("the body is not JSON"))?;
    request
        .get("model")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or(EgressError::ModelRequestRefused(
            "the request names no model",
        ))
}

impl<Sessions, Credentials, Tokens, Forward, Approvals>
    EgressServiceImpl<Sessions, Credentials, Tokens, Forward, Approvals>
where
    Sessions: SessionAuthority + 'static,
    Credentials: McpCredentials,
    Tokens: GithubTokens,
    Forward: Forwarder + 'static,
    Approvals: OwnerApprovals,
{
    /// A `tools/call` to a connected app (Composio or Pipedream) is an
    /// outside action: admitted before it is sent, and a charged one is
    /// finished after, charged only when the upstream answered with success
    /// and, for a JSON answer, no tool error. Everything else passes through.
    async fn metered(
        &self,
        token: &SessionToken,
        target: EgressTarget,
        request: ProxyRequest,
    ) -> Result<ProxyResponse, EgressError> {
        // A shared server never takes the forwarding path: every request to
        // it is answered or gated in `shared_exchange`.
        if let EgressTarget::McpServer(McpDestination::Shared(key)) = &target {
            return self.shared_exchange(token, key, request).await;
        }
        // A custom server is sent only its handshake, listing and tool
        // calls, one message at a time; every other method would reach it
        // without passing a gate (`custom_methods`).
        let request = if matches!(target, EgressTarget::McpServer(McpDestination::Custom(_)))
            && *request.method() == Method::POST
        {
            let (mut parts, bytes) = read_mcp_body(request).await?;
            let canonical = custom_methods::allowed_custom_request(&bytes)?;
            parts.headers.remove(http::header::CONTENT_LENGTH);
            ProxyRequest::from_parts(parts, full_body(canonical))
        } else {
            request
        };
        if self.outside_actions.is_none() && self.send_check.is_none() {
            return self.authorize_and_forward(token, target, request).await;
        }
        let connected = matches!(
            target,
            EgressTarget::McpServer(McpDestination::Connected(_))
        );
        // A server the person added is never metered, but its tool calls
        // are checked for do-not-contact like any connected app's.
        let custom = self.send_check.is_some()
            && matches!(target, EgressTarget::McpServer(McpDestination::Custom(_)));
        if !(connected || custom) || *request.method() != Method::POST {
            return self.authorize_and_forward(token, target, request).await;
        }
        if custom {
            return self.checked_custom(token, target, request).await;
        }
        let (mut parts, bytes) = read_mcp_body(request).await?;
        // Fail closed: a connected app takes one JSON-RPC object at a time,
        // with a method this proxy knows. A batch, a tools/call it cannot
        // read with an id (a notification), or another method would
        // otherwise reach the app unmetered. What is sent is the value as
        // read here, so a duplicate key cannot be judged one way here and
        // run another way upstream.
        let value: Option<serde_json::Value> = serde_json::from_slice(&bytes).ok();
        let Some(object) = value.as_ref().and_then(serde_json::Value::as_object) else {
            return Err(EgressError::Unroutable(
                "a connected app takes one JSON-RPC request at a time".into(),
            ));
        };
        let method = object.get("method").and_then(serde_json::Value::as_str);
        let passes = match method {
            // A response to the app's own request.
            None => object.contains_key("result") || object.contains_key("error"),
            Some(method) => {
                PASS_THROUGH_METHODS.contains(&method) || method.starts_with("notifications/")
            }
        };
        let canonical = serde_json::to_vec(&value)
            .map_err(|error| EgressError::Internal(rootcause::report!(error).into()))?;
        parts.headers.remove(http::header::CONTENT_LENGTH);
        let bytes = bytes::Bytes::from(canonical);
        let request = ProxyRequest::from_parts(parts, full_body(bytes.clone()));
        if passes {
            return self.authorize_and_forward(token, target, request).await;
        }
        if method != Some(TOOLS_CALL_METHOD) {
            return Err(EgressError::Unroutable(
                "a connected app takes only tool calls and the MCP handshake".into(),
            ));
        }
        let Some(call) = ToolsCall::parse(&bytes).filter(|call| !call.id.is_null()) else {
            return Err(EgressError::Unroutable(
                "a tool call to a connected app needs an id and a tool name".into(),
            ));
        };
        // Authorized first, so an unverified token is never metered or
        // answered with anything but the usual refusal.
        let grant = self.sessions.authorize(token).await?;
        let tool = match &target {
            EgressTarget::McpServer(McpDestination::Connected(slug)) => {
                format!("{}:{}", slug.as_str(), call.name)
            }
            _ => call.name.clone(),
        };
        // Do-not-contact first: a call that would reach someone who may not
        // be contacted is never sent, metered or not.
        if let Some(check) = &self.send_check
            && let Err(text) = check.check(&grant.owner, &tool, &call.arguments).await
        {
            return Ok(crate::domain::model::tool_result_response(call.id, text));
        }
        let Some(meter) = &self.outside_actions else {
            return self.authorize_and_forward(token, target, request).await;
        };
        let action = match meter
            .admit(
                &grant.owner,
                &tool,
                crate::domain::ports::OutsideOrigin::Session(grant.session),
                // The arguments as read here are the ones sent.
                ai_toolset::outside::reach(&tool, &call.arguments),
            )
            .await
        {
            Ok(OutsideAdmit::Run { action }) => action,
            Ok(OutsideAdmit::Refuse(text)) => {
                return Ok(crate::domain::model::tool_result_response(call.id, text));
            }
            Err(error) => {
                tracing::warn!(error = ?error, "outside action admission unavailable");
                return Ok(crate::domain::model::tool_result_response(
                    call.id,
                    OUTSIDE_PAUSED.to_owned(),
                ));
            }
        };
        let result = self.authorize_and_forward(token, target, request).await;
        let Some(action) = action else {
            return result;
        };
        let (succeeded, result) = match result {
            Ok(response) => match succeeded(response, &call.id).await {
                Ok((succeeded, response)) => (succeeded, Ok(response)),
                // The call reached the app; its answer was lost on the way
                // back. Charged, as the app was billed for it.
                Err(error) => (true, Err(error)),
            },
            Err(error) => (false, Err(error)),
        };
        meter.finish(&grant.owner, action, succeeded).await;
        result
    }

    /// A custom server's request, failing closed like a connected app's: a
    /// batch holding a tool call and a tool call this proxy cannot read are
    /// refused, a `tools/call` is checked for do-not-contact, and what is
    /// sent is the value as read here (so a duplicate key cannot be judged
    /// one way and run another). Other methods and responses pass.
    async fn checked_custom(
        &self,
        token: &SessionToken,
        target: EgressTarget,
        request: ProxyRequest,
    ) -> Result<ProxyResponse, EgressError> {
        let (mut parts, bytes) = read_mcp_body(request).await?;
        let Some(value) = serde_json::from_slice::<serde_json::Value>(&bytes).ok() else {
            return Err(EgressError::Unroutable(
                "a custom server takes JSON-RPC requests".into(),
            ));
        };
        let is_call = |item: &serde_json::Value| {
            item.get("method").and_then(serde_json::Value::as_str) == Some(TOOLS_CALL_METHOD)
        };
        if value
            .as_array()
            .is_some_and(|items| items.iter().any(is_call))
        {
            return Err(EgressError::Unroutable(
                "send tool calls to a custom server one at a time".into(),
            ));
        }
        let canonical = bytes::Bytes::from(
            serde_json::to_vec(&value)
                .map_err(|error| EgressError::Internal(rootcause::report!(error).into()))?,
        );
        parts.headers.remove(http::header::CONTENT_LENGTH);
        if is_call(&value) {
            let Some(call) = ToolsCall::parse(&canonical).filter(|call| !call.id.is_null()) else {
                return Err(EgressError::Unroutable(
                    "a tool call to a custom server needs an id and a tool name".into(),
                ));
            };
            if let Some(check) = &self.send_check {
                let grant = self.sessions.authorize(token).await?;
                let tool = format!("custom:{}", call.name);
                if let Err(text) = check.check(&grant.owner, &tool, &call.arguments).await {
                    return Ok(crate::domain::model::tool_result_response(call.id, text));
                }
            }
        }
        let request = ProxyRequest::from_parts(parts, full_body(canonical));
        self.authorize_and_forward(token, target, request).await
    }

    async fn authorize_and_forward(
        &self,
        token: &SessionToken,
        target: EgressTarget,
        mut request: ProxyRequest,
    ) -> Result<ProxyResponse, EgressError> {
        ensure_method_allowed(request.method())?;

        // Authorize before resolving: resolution reads the owner's connected
        // servers, and an unverified token must not be able to probe which
        // of those exist.
        let grant = self.sessions.authorize(token).await?;
        let span = tracing::Span::current();
        span.record("session", tracing::field::display(&grant.session));
        span.record("owner", tracing::field::display(&grant.owner));

        // A direct caller on Macro's server: a chat runner (its config asks)
        // or a managed sandbox (its verified token says so). Its every body
        // passes the direct-tool gate below, which needs the actor
        // transport; without one it is refused rather than forwarded.
        let direct_caller = matches!(&target, EgressTarget::McpServer(McpDestination::Macro))
            && (crate::domain::sandbox_tools::MacroCatalog::requested(
                request
                    .headers()
                    .get(crate::domain::sandbox_tools::COMPACT_CATALOG_HEADER)
                    .and_then(|value| value.to_str().ok()),
            ) == Some(crate::domain::sandbox_tools::MacroCatalog::Direct)
                || (self.compact_sandbox_catalog
                    && grant.origin == crate::domain::model::SessionOrigin::ManagedSandbox));
        if direct_caller && *request.method() == Method::POST && self.actor_mcp.is_none() {
            return Err(EgressError::Unroutable(
                "direct tools are not available on this deployment".into(),
            ));
        }

        if self.actor_mcp.is_some()
            && matches!(&target, EgressTarget::McpServer(destination) if !matches!(destination, McpDestination::Preview))
            && *request.method() == Method::POST
        {
            let (mut parts, bytes) = read_mcp_body(request).await?;
            // Only a single request (or a lifecycle notification) reaches
            // the gate below; batches and other notifications would skip
            // it, so they are refused unsent.
            let bytes = if direct_caller {
                // Sent as read here, so its length is recomputed.
                parts.headers.remove(http::header::CONTENT_LENGTH);
                direct::allowed_direct_request(&bytes)?
            } else {
                bytes
            };
            let requested_catalog = crate::domain::sandbox_tools::MacroCatalog::requested(
                parts
                    .headers
                    .get(crate::domain::sandbox_tools::COMPACT_CATALOG_HEADER)
                    .and_then(|value| value.to_str().ok()),
            );
            let mut body = bytes.clone();
            if let Some(rpc) = peek_json_rpc(&bytes)
                && matches!(rpc.method.as_str(), "tools/list" | "tools/call")
                && let EgressTarget::McpServer(destination) = &target
            {
                let mut value: serde_json::Value = serde_json::from_slice(&bytes)
                    .map_err(|error| EgressError::Internal(rootcause::report!(error).into()))?;
                // The meta-tools of a direct runner (its config asks) or a
                // managed sandbox (its verified token says so): a search or
                // a description is answered here from the public catalog,
                // and a `CallTool` becomes a call of the tool it names
                // before any check below runs.
                if matches!(destination, McpDestination::Macro)
                    && direct_caller
                    && rpc.method == "tools/call"
                {
                    match direct::meta_call(&mut value) {
                        direct::MetaCall::Lookup => {
                            return self.direct_lookup(&grant, destination, &value).await;
                        }
                        direct::MetaCall::Refused(text) => {
                            return Ok(crate::domain::model::tool_result_response(rpc.id, text));
                        }
                        // A `CallTool` reaches only a tool of the caller's
                        // own catalog, which never holds code mode.
                        direct::MetaCall::Unwrapped => {
                            let tool = value["params"]["name"].as_str().unwrap_or_default();
                            if let Some(text) =
                                self.direct_call_refusal(&grant, destination, tool).await?
                            {
                                return Ok(crate::domain::model::tool_result_response(
                                    rpc.id, text,
                                ));
                            }
                        }
                        // Called by name, a tool must be one the caller was
                        // listed; any other public tool goes through
                        // `CallTool`, which checks it against the catalog.
                        direct::MetaCall::NotMeta => {
                            let listed = if grant.origin
                                == crate::domain::model::SessionOrigin::ManagedSandbox
                                && self.compact_sandbox_catalog
                            {
                                crate::domain::sandbox_tools::MacroCatalog::ManagedSandbox
                            } else {
                                crate::domain::sandbox_tools::MacroCatalog::Direct
                            };
                            let tool = value["params"]["name"].as_str().unwrap_or_default();
                            if !listed.lists(tool) {
                                return Ok(crate::domain::model::tool_result_response(
                                    rpc.id,
                                    direct::unlisted_refusal(tool),
                                ));
                            }
                        }
                    }
                }
                let public = matches!(destination, McpDestination::Macro)
                    && rpc.method == "tools/call"
                    && !spends_owner_access(
                        MACRO_SERVER_SLUG,
                        value["params"]["name"].as_str().unwrap_or_default(),
                    );
                if public {
                    if let Some(arguments) = value["params"]["arguments"].as_object_mut() {
                        arguments.remove(ai_toolset::actor::ACTING_AS);
                    }
                } else if rpc.method == "tools/list" {
                    return self
                        .actor_exchange(token, &grant, destination, value, requested_catalog)
                        .await;
                } else {
                    match actor::owner_call_arguments(&grant, &value) {
                        Ok(Some(arguments)) => value["params"]["arguments"] = arguments,
                        Ok(None) => {
                            return self
                                .actor_exchange(token, &grant, destination, value, requested_catalog)
                                .await;
                        }
                        Err(error) => {
                            return Ok(crate::domain::model::tool_result_response(
                                rpc.id,
                                error.to_string(),
                            ));
                        }
                    }
                }
                body = serde_json::to_vec(&value)
                    .map_err(|error| EgressError::Internal(rootcause::report!(error).into()))?
                    .into();
                parts.headers.remove(http::header::CONTENT_LENGTH);
            }
            request = ProxyRequest::from_parts(parts, full_body(body));
        }

        let call = match &target {
            EgressTarget::McpServer(McpDestination::Preview) => {
                let (url, local) = self.preview_mcp.as_ref().ok_or_else(|| {
                    EgressError::Unroutable("preview service is not configured".into())
                })?;
                // Unlike user tools, this tool must retain the authenticated session identity.
                // The destination is deployment configuration, never supplied by an agent.
                let bearer = crate::domain::model::BearerToken::new(token.as_str());
                if *local {
                    crate::domain::model::UpstreamCall::bearer_over_local_cleartext(
                        url.clone(),
                        bearer,
                    )
                } else {
                    crate::domain::model::UpstreamCall::bearer(url.clone(), bearer)?
                }
            }

            EgressTarget::McpServer(
                destination @ (McpDestination::Macro
                | McpDestination::Connected(_)
                | McpDestination::Custom(_)),
            ) => {
                let (call, answer): (UpstreamCall, Option<Answer>) = match self
                    .credentials
                    .resolve(
                        &grant.owner,
                        grant.agent,
                        grant.session.as_uuid(),
                        destination,
                    )
                    .await?
                {
                    McpResolution::Connected(call) => (call, None),
                    // The owner has no grant for this app, but it can
                    // still be addressed for them: the handshake and tool
                    // listing go through, and a tool call is answered
                    // here with a result the model can act on. Only a
                    // Pipedream app resolves this way; Macro's own server
                    // has no grant to lack, and a custom server with no
                    // row is refused by its resolver outright.
                    McpResolution::Unconnected(call) => match destination {
                        McpDestination::Connected(slug) => {
                            let name = grant.display_name(slug);
                            let slug = slug.clone();
                            let answer: Answer = Box::new(move |id| {
                                tracing::info!(
                                    app = %slug,
                                    "answering tools/call for an app the owner has not connected"
                                );
                                not_connected_tool_result(&slug, &name, id)
                            });
                            (call, Some(answer))
                        }
                        _ => (call, None),
                    },
                    // The owner connected this server once and the grant
                    // has since died. Same treatment: the handshake is
                    // forwarded bare, in case the server allows it, and a
                    // tool call is answered with how to reconnect.
                    McpResolution::Disconnected { call, name } => {
                        let answer: Answer = Box::new(move |id| {
                            tracing::info!(
                                server = %name,
                                "answering tools/call for a server whose grant has died"
                            );
                            disconnected_tool_result(&name, id)
                        });
                        (call, Some(answer))
                    }
                };
                match answer {
                    None => call,
                    Some(answer) => match Self::answer_unconnected(answer, request).await? {
                        Unconnected::Answered(response) => return Ok(response),
                        Unconnected::Forward(forwarded) => {
                            request = forwarded;
                            call
                        }
                    },
                }
            }
            EgressTarget::GitHubGit { endpoint } if grant.code_project.is_some() => {
                // A code project is the session's source instead of a GitHub
                // repository. Pushes are refused before anyone is asked:
                // changes go through the project tools, which scan for
                // secrets and record who wrote them. A fetch follows the same
                // approval rule as any git request, then gets a read-only
                // credential for this one project, minted only after the
                // adapter confirms the project is in the owner's team.
                if git_access::writes(endpoint) {
                    return Err(EgressError::CodeProjectPush);
                }
                let project = grant
                    .code_project
                    .ok_or(EgressError::CodeProjectUnavailable)?;
                let code_projects = self
                    .code_projects
                    .as_ref()
                    .ok_or(EgressError::CodeProjectUnavailable)?;
                self.authorize_git(&grant, endpoint).await?;
                let base = code_projects.read_access(&grant.owner, project).await?;
                let url = base
                    .url()
                    .join(&endpoint.path_and_query())
                    .map_err(|error| {
                        EgressError::Internal(rootcause::report!(
                            "git endpoint is not a url: {error}"
                        ))
                    })?;
                base.redirected_to(url)?
            }
            // Handled before this function; reaching here would forward a
            // shared server's request ungated, so it is refused.
            EgressTarget::McpServer(McpDestination::Shared(_)) => {
                return Err(EgressError::Unroutable(
                    "a shared server is not forwarded".into(),
                ));
            }
            EgressTarget::GitHubGit { endpoint } => {
                // The repository is the grant's, never the request's: a
                // session works on exactly one, and the sandbox has no way to
                // name another because there is no place in the route to put
                // one.
                let repo = grant.repo.as_ref().ok_or(EgressError::Unauthenticated(
                    "the session has no repository for git access",
                ))?;
                // The owner's installation is spent only in their own turn or
                // with their approval, as their tools are. Checked before a
                // token is minted.
                self.authorize_git(&grant, endpoint).await?;
                let base = self.tokens.resolve(&grant.owner, repo).await?;

                // The endpoint comes from the allowlist, not from the port, so
                // no credential adapter can widen what the sandbox reaches.
                let url = base
                    .url()
                    .join(&endpoint.path_and_query())
                    .map_err(|error| {
                        EgressError::Internal(rootcause::report!(
                            "git endpoint is not a url: {error}"
                        ))
                    })?;
                base.redirected_to(url)?
            }
        };

        // Chosen once, here, from the destination kind and the URL just
        // resolved for it: this deployment's own upstreams may sit on its
        // private network, everything else is held to public addresses.
        let forward = match &target {
            EgressTarget::McpServer(destination) => self
                .deployment_upstream(destination, call.url())
                .map_or(&self.forward, |deployment| &deployment.forward),
            EgressTarget::GitHubGit { .. } => &self.forward,
        };
        let forward = Arc::clone(forward);

        tracing::info!(
            session = %grant.session,
            owner = %grant.owner,
            upstream = %target.name(),
            method = %request.method(),
            "proxying",
        );

        *request.uri_mut() = call.url().as_str().parse::<Uri>().map_err(|error| {
            EgressError::Internal(rootcause::report!("upstream url is not a uri: {error}"))
        })?;

        // Strip first, stamp second, and never the other way round: the
        // sandbox's own `Authorization` is this session's token, and the
        // strip list contains `authorization` precisely so that no request
        // can carry it upstream. Doing it in this order means the header the
        // upstream sees is the one resolved for the owner, whatever the
        // sandbox sent.
        sanitize_request_headers(request.headers_mut());
        if let Some(authorization) = call.authorization().header_value()? {
            request.headers_mut().insert(AUTHORIZATION, authorization);
        }
        // Scoping headers are half of the credential - for Pipedream they are
        // what says whose account the bearer spends - so they get the same
        // treatment: stamped from the resolved call after the strip, never
        // taken from the request.
        for (name, value) in call.scope_headers() {
            request.headers_mut().insert(name.clone(), value.clone());
        }

        // A turn somebody other than the owner prompted spends the owner's
        // access only with their say-so, one tool call at a time, and so does
        // a write the owner confirms even in their own turn. Checked last, so
        // the held request is already addressed and stamped, and an app the
        // owner has not connected was answered above without asking anyone -
        // nothing would run.
        // Before any turn there is nobody to ask, so nothing leaves the
        // workspace: an outward call with no turn behind it is refused.
        if let EgressTarget::McpServer(destination) = &target
            && grant.prompter.is_none()
            && !matches!(destination, McpDestination::Preview)
            && *request.method() == Method::POST
        {
            let (parts, bytes) = read_mcp_body(request).await?;
            let server_slug = match destination {
                McpDestination::Macro | McpDestination::Preview => MACRO_SERVER_SLUG.to_owned(),
                McpDestination::Connected(slug) => slug.as_str().to_owned(),
                McpDestination::Custom(key) => format!("custom-{key}"),
                // Answered in `shared_exchange` before this; named as there.
                McpDestination::Shared(key) => format!("shared-{key}"),
            };
            if let Some(call) = ToolsCall::parse(&bytes)
                && crate::domain::approval::sends_outward(&server_slug, &call.name, &call.arguments)
            {
                return Ok(crate::domain::model::tool_result_response(
                    call.id,
                    NO_TURN_OUTWARD.into(),
                ));
            }
            request = ProxyRequest::from_parts(parts, full_body(bytes));
        }

        if let EgressTarget::McpServer(destination) = &target
            && grant.prompter.is_some()
            && !matches!(destination, McpDestination::Preview)
            && *request.method() == Method::POST
        {
            let (parts, bytes) = read_mcp_body(request).await?;
            let (server_slug, server_name) = match destination {
                // Session-scoped previews spend nobody's access; exempt above.
                McpDestination::Macro | McpDestination::Preview => {
                    (MACRO_SERVER_SLUG.to_owned(), brand::brand().name.clone())
                }
                McpDestination::Connected(slug) => {
                    (slug.as_str().to_owned(), grant.display_name(slug))
                }
                // Known only by the hash of its URL here; nothing on the path
                // carries the name the owner gave it.
                McpDestination::Custom(key) => {
                    (format!("custom-{key}"), "custom MCP server".to_owned())
                }
                // Never reaches here (refused above); named for the match.
                McpDestination::Shared(key) => {
                    (format!("shared-{key}"), "shared MCP server".to_owned())
                }
            };
            let parsed = ToolsCall::parse(&bytes);
            let ask_first = match &parsed {
                Some(call) => {
                    self.owner_asks_first(&grant, &server_slug, &call.name, &call.arguments)
                        .await
                }
                None => false,
            };
            let held = parsed.and_then(|call| {
                let prompter = grant
                    .approval_prompter(&server_slug, &call.name, &call.arguments, ask_first)?
                    .clone();
                Some((call, prompter))
            });
            // Nobody attends this session's turns: the call never waits on a
            // stream for a card. It asks and answers at once, and is
            // forwarded below only once its person approved this exact call.
            let held = match held {
                Some((call, prompter)) if grant.unattended => {
                    let answer = self
                        .held_answer(
                            &grant,
                            crate::domain::approval::InProcessCall {
                                session: grant.session,
                                owner: grant.owner.clone(),
                                prompter,
                                server_slug: server_slug.clone(),
                                server_name: server_name.clone(),
                                tool_name: call.name.clone(),
                                arguments: call.arguments.clone(),
                                wait: None,
                            },
                        )
                        .await?;
                    if let Some(text) = answer {
                        return Ok(crate::domain::model::tool_result_response(call.id, text));
                    }
                    None
                }
                held => held,
            };
            if let Some((call, prompter)) = held {
                let forward = Arc::clone(&forward);
                let sessions = Arc::clone(&self.sessions);
                let token = SessionToken::new(token.as_str());
                let original_turn = grant.prompter.clone();
                let request_id = call.id.clone();
                return self
                    .approvals
                    .hold(HeldCall {
                        session: grant.session,
                        owner: grant.owner.clone(),
                        prompter,
                        server_slug,
                        server_name,
                        call,
                        request: ProxyRequest::from_parts(parts, full_body(bytes)),
                        forward: Box::new(move |request| {
                            Box::pin(async move {
                                let current = sessions.authorize(&token).await?;
                                if current.prompter != original_turn {
                                    return Ok(crate::domain::model::tool_result_response(
                                        request_id,
                                        "The original turn ended; this tool did not run.".into(),
                                    ));
                                }
                                let mut response = forward.forward(request).await?;
                                sanitize_response_headers(response.headers_mut());
                                Ok(response)
                            })
                        }),
                    })
                    .await;
            }
            // The agent giving up on a call it is waiting on: the hold has to
            // hear it too, or the owner is asked about a call nobody wants.
            if let Some(request_id) = cancelled_request_id(&bytes) {
                self.approvals.withdraw(grant.session, &request_id).await?;
            }
            request = ProxyRequest::from_parts(parts, full_body(bytes));
        }

        // A GET on an MCP target opens the server's event stream. Those are
        // the requests a client reopens in a loop when the upstream keeps
        // closing them, so its body is watched to its end - the one place the
        // upstream's side of the loop can be seen.
        let event_stream =
            matches!(target, EgressTarget::McpServer(_)) && *request.method() == Method::GET;

        let mut response = forward.forward(request).await?;
        sanitize_response_headers(response.headers_mut());

        let status = response.status();
        tracing::Span::current().record("upstream_status", status.as_u16());
        if status.is_success() {
            tracing::debug!(%status, "upstream answered");
        } else {
            tracing::warn!(
                session = %grant.session,
                upstream = %target.name(),
                %status,
                "upstream answered with a failure status"
            );
        }

        if event_stream {
            let identity = StreamIdentity {
                session: grant.session,
                upstream: target.name(),
                status: response.status().as_u16(),
                content_type: response
                    .headers()
                    .get(http::header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned),
            };
            tracing::info!(
                session = %identity.session,
                upstream = %identity.upstream,
                status = identity.status,
                content_type = identity.content_type.as_deref(),
                "MCP event stream opened"
            );
            return Ok(response.map(|body| ObservedBody::new(body, identity).boxed_unsync()));
        }

        Ok(response)
    }
}

/// Logs a failed proxy call in the current span.
///
/// Unlike `#[instrument(err)]`, whose level is fixed, this keeps a closed
/// session at INFO: ending a session revokes its egress, and the session's MCP
/// clients still make a last reconnect or `DELETE` after it closes. Every other
/// refusal or failure stays at ERROR.
fn log_proxy_error(error: &EgressError) {
    match error {
        EgressError::SessionClosed => tracing::info!(error = %error),
        _ => tracing::error!(error = %error),
    }
}

/// What became of a request to a server the owner has no live grant for.
enum Unconnected {
    /// The proxy answered it itself; nothing goes upstream.
    Answered(ProxyResponse),
    /// Forward it, addressed for the owner, so the handshake and tool listing
    /// work. The body has been read and put back.
    Forward(ProxyRequest),
}

/// How a `tools/call` with the given JSON-RPC id is answered in the
/// upstream's place.
type Answer = Box<dyn FnOnce(serde_json::Value) -> ProxyResponse + Send>;

impl<Sessions, Credentials, Tokens, Forward, Approvals>
    EgressServiceImpl<Sessions, Credentials, Tokens, Forward, Approvals>
{
    /// A server the owner has no live grant for: forward everything except
    /// `tools/call`.
    ///
    /// `initialize`, `tools/list`, notifications, the GET event stream and
    /// DELETE all go to the upstream addressed for the owner, so the agent's
    /// client completes its handshake and sees the server's real tools from
    /// the first turn. A `tools/call` is answered here with `answer` - a tool
    /// result that names the server and how to connect it - and the moment
    /// the owner does, the same advertised server resolves as connected and
    /// calls flow through, with nothing re-attached.
    async fn answer_unconnected(
        answer: Answer,
        request: ProxyRequest,
    ) -> Result<Unconnected, EgressError> {
        if *request.method() != Method::POST {
            return Ok(Unconnected::Forward(request));
        }
        let (parts, bytes) = read_mcp_body(request).await?;

        if let Some(call) = peek_json_rpc(&bytes)
            && call.method == TOOLS_CALL_METHOD
        {
            return Ok(Unconnected::Answered(answer(call.id)));
        }

        Ok(Unconnected::Forward(ProxyRequest::from_parts(
            parts,
            full_body(bytes),
        )))
    }
}

/// Read an MCP request body the proxy has to look inside, up to
/// [`MAX_MCP_REQUEST_BYTES`].
async fn read_mcp_body(
    request: ProxyRequest,
) -> Result<(http::request::Parts, bytes::Bytes), EgressError> {
    read_body(request, MAX_MCP_REQUEST_BYTES).await
}

/// Read a request body whole, refusing one over `limit` bytes.
async fn read_body(
    request: ProxyRequest,
    limit: usize,
) -> Result<(http::request::Parts, bytes::Bytes), EgressError> {
    let (parts, mut body) = request.into_parts();
    let mut bytes = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|error| {
            EgressError::Internal(rootcause::report!("could not read a request body: {error}"))
        })?;
        if let Ok(data) = frame.into_data() {
            if bytes.len() + data.len() > limit {
                return Err(EgressError::RequestTooLarge);
            }
            bytes.extend_from_slice(&data);
        }
    }
    Ok((parts, bytes::Bytes::from(bytes)))
}

/// Methods sent to a connected app unmetered: the handshake and tool
/// listing, none of which runs anything. Every other method but `tools/call`
/// (and notifications) is refused.
const PASS_THROUGH_METHODS: &[&str] = &["initialize", "ping", "tools/list"];

/// Told to the agent when the outside-action meter cannot answer.
const OUTSIDE_PAUSED: &str = "Actions in outside apps are paused for a moment. Try again shortly.";

/// The most bytes of a JSON answer read to see whether the tool failed.
const MAX_INSPECTED_ANSWER_BYTES: usize = 4 * 1024 * 1024;

/// Whether an upstream answer is a success worth charging: a success status
/// and no `result.isError` in the answer to call `id`. A JSON answer of
/// bounded size, or an event stream, is read (at most
/// [`MAX_INSPECTED_ANSWER_BYTES`]) and passed on whole; any other answer is
/// judged by its status and passed on untouched. A stream past the bound is
/// an error: the call reached the app, so the caller charges it.
async fn succeeded(
    response: ProxyResponse,
    id: &serde_json::Value,
) -> Result<(bool, ProxyResponse), EgressError> {
    if !response.status().is_success() {
        return Ok((false, response));
    }
    let content_type = response
        .headers()
        .get(http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let stream = content_type.starts_with("text/event-stream");
    // The body's own bound, since the response's Content-Length is
    // stripped on the way back.
    let bounded = http_body::Body::size_hint(response.body())
        .upper()
        .is_some_and(|length| length <= MAX_INSPECTED_ANSWER_BYTES as u64);
    if !(stream || (content_type.starts_with("application/json") && bounded)) {
        return Ok((true, response));
    }
    let (parts, mut body) = response.into_parts();
    let mut read = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|error| {
            EgressError::Upstream(rootcause::report!(
                "could not read an upstream answer: {error}"
            ))
        })?;
        if let Ok(data) = frame.into_data() {
            if read.len() + data.len() > MAX_INSPECTED_ANSWER_BYTES {
                return Err(EgressError::Upstream(rootcause::report!(
                    "an upstream answer was larger than the proxy reads"
                )));
            }
            read.extend_from_slice(&data);
        }
    }
    let bytes = bytes::Bytes::from(read);
    let answers: Vec<serde_json::Value> = if stream {
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .filter_map(|data| serde_json::from_str(data.trim()).ok())
            .collect()
    } else {
        serde_json::from_slice(&bytes).ok().into_iter().collect()
    };
    let tool_error = answers.iter().any(|answer| {
        answer.get("id") == Some(id) && answer["result"]["isError"] == serde_json::Value::Bool(true)
    });
    Ok((
        !tool_error,
        ProxyResponse::from_parts(parts, full_body(bytes)),
    ))
}

fn full_body(bytes: bytes::Bytes) -> crate::domain::model::ProxyBody {
    Full::new(bytes)
        .map_err(|never| match never {})
        .boxed_unsync()
}

/// The request id a `notifications/cancelled` names.
fn cancelled_request_id(body: &[u8]) -> Option<serde_json::Value> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    if value.get("method")?.as_str()? != "notifications/cancelled" {
        return None;
    }
    value
        .get("params")?
        .get("requestId")
        .filter(|id| !id.is_null())
        .cloned()
}

mod actor;
mod app_turns;
mod custom_methods;
mod direct;
mod git_access;
mod shared;
