//! Macro Internal MCP: session tools served by the harness, separate from workspace MCP.

use agent_code_mode::{domain::SessionCodeMode, inbound::toolset::CodeModeToolContext};
use agent_code_mode::{domain::reviews::ReviewService, inbound::reviews::ReviewToolContext};
use std::sync::{Arc, OnceLock};

use agent_session::domain::model::AgentSession;
use agent_session::domain::ports::AgentSessionRepo;
use agent_session::{
    domain::{pull_request::SessionPullRequests, session_task::SessionTasks},
    inbound::toolset::{LinkTask, SessionToolContext, SetPullRequest, TaskPullRequestsTool},
};
use ai_toolset::{AsyncToolCollection, RequestContext, ToolSet};
use axum::{
    Router,
    extract::Request,
    middleware::{self, Next},
    response::Response,
};
use cognition::domain::Cognition;
use rmcp::{
    ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
        PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
    },
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};

mod authenticated_session;
use authenticated_session::AuthenticatedSession;

pub(crate) mod routine_drafts;
use routine_drafts::SUBMIT_ROUTINE_DRAFT;

#[cfg(test)]
mod test;

fn toolset() -> AsyncToolCollection<SessionToolContext> {
    AsyncToolCollection::new()
        .add_tool::<SetPullRequest, SessionToolContext>()
        .add_tool::<LinkTask, SessionToolContext>()
        .add_tool::<TaskPullRequestsTool, SessionToolContext>()
}

/// The tools this server lists: the session tools, code mode's when
/// `code_mode`, and the review tools, each but code mode's with the actor
/// choice.
pub(crate) fn listed_tools(code_mode: bool) -> Vec<Tool> {
    let mut definitions: Vec<_> = toolset()
        .tools
        .iter()
        .map(|(name, tool)| {
            Tool::new(
                name.clone(),
                tool.description.clone(),
                Arc::new(tool.input_schema.clone()),
            )
            .with_title(tool.annotations.title)
            .annotate(
                ToolAnnotations::with_title(tool.annotations.title)
                    .read_only(tool.annotations.kind.read_only_hint())
                    .destructive(tool.annotations.kind.destructive_hint())
                    .idempotent(tool.annotations.idempotent)
                    .open_world(tool.annotations.open_world),
            )
        })
        .collect();
    if code_mode {
        definitions.extend(
            agent_code_mode::inbound::toolset::toolset()
                .tools
                .iter()
                .map(|(name, tool)| {
                    Tool::new(
                        name.clone(),
                        // ExecuteCode names the markdown edit tool this
                        // deployment offers (AI_EDITING_MODE).
                        ai_tools::editing_mode::code_tool_description(
                            ai_tools::editing_mode::ai_editing_mode(),
                            &tool.description,
                        ),
                        Arc::new(tool.input_schema.clone()),
                    )
                    .with_title(tool.annotations.title)
                    .annotate(
                        ToolAnnotations::with_title(tool.annotations.title)
                            .read_only(tool.annotations.kind.read_only_hint())
                            .destructive(tool.annotations.kind.destructive_hint())
                            .idempotent(tool.annotations.idempotent)
                            .open_world(tool.annotations.open_world),
                    )
                }),
        );
    }
    definitions.extend(
        agent_code_mode::inbound::reviews::toolset()
            .tools
            .iter()
            .map(|(name, tool)| {
                Tool::new(
                    name.clone(),
                    tool.description.clone(),
                    Arc::new(tool.input_schema.clone()),
                )
                .with_title(tool.annotations.title)
                .annotate(
                    ToolAnnotations::with_title(tool.annotations.title)
                        .read_only(tool.annotations.kind.read_only_hint())
                        .destructive(tool.annotations.kind.destructive_hint())
                        .idempotent(tool.annotations.idempotent)
                        .open_world(tool.annotations.open_world),
                )
            }),
    );
    for tool in &mut definitions {
        if !matches!(
            tool.name.as_ref(),
            "DescribeCodeTools" | "ReadCodeDocs" | "ExecuteCode"
        ) && !agent_code_mode::inbound::reviews::WITHOUT_ACTOR.contains(&tool.name.as_ref())
        {
            ai_toolset::actor::add_actor_schema(Arc::make_mut(&mut tool.input_schema));
        }
    }
    definitions
}

/// The tool a routine draft's session hands its routine back with, listed
/// only to such a session ([`routine_drafts::drafts_a_routine`]). It runs as
/// the session's owner, so it takes no actor choice.
fn draft_tools() -> Vec<Tool> {
    routine_drafts::toolset()
        .tools
        .iter()
        .map(|(name, tool)| {
            Tool::new(
                name.clone(),
                tool.description.clone(),
                Arc::new(tool.input_schema.clone()),
            )
            .with_title(tool.annotations.title)
            .annotate(
                ToolAnnotations::with_title(tool.annotations.title)
                    .read_only(tool.annotations.kind.read_only_hint())
                    .destructive(tool.annotations.kind.destructive_hint())
                    .idempotent(tool.annotations.idempotent)
                    .open_world(tool.annotations.open_world),
            )
        })
        .collect()
}

/// The session the request authenticated, put there by [`authenticate`].
fn authenticated(
    context: &rmcp::service::RequestContext<rmcp::RoleServer>,
) -> Option<&AuthenticatedSession> {
    context
        .extensions
        .get::<axum::http::request::Parts>()
        .and_then(|parts| parts.extensions.get::<AuthenticatedSession>())
}

/// Code mode's tools on this server.
const CODE_MODE_TOOLS: [&str; 3] = ["ExecuteCode", "DescribeCodeTools", "ReadCodeDocs"];

/// Whether the caller works on direct tools: then code mode is neither
/// listed nor run. An opencode chat runner asks for them
/// (`x-amalgament-catalog: direct`, which only narrows); the sandboxed coder
/// always works on them, told by its session token: minted for a managed
/// sandbox, and already matched to the session by `authenticate` before any
/// handler runs (owner decision, 2026-11-27).
fn asks_for_direct_tools(context: &rmcp::service::RequestContext<rmcp::RoleServer>) -> bool {
    let Some(parts) = context.extensions.get::<axum::http::request::Parts>() else {
        return false;
    };
    let asked = parts
        .headers
        .get(agent_egress::domain::sandbox_tools::COMPACT_CATALOG_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        == Some(agent_egress::domain::sandbox_tools::COMPACT_CATALOG_DIRECT);
    asked || is_managed_sandbox(&parts.headers)
}

/// Whether `headers` carry a session token minted for a managed sandbox.
fn is_managed_sandbox(headers: &axum::http::HeaderMap) -> bool {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|token| {
            agent_egress::domain::model::SessionToken::new(token.trim()).origin()
                == agent_egress::domain::model::SessionOrigin::ManagedSandbox
        })
}

/// A tool request run in `grant`'s session as `user`: it names the session
/// (the server's own id), so the outside-action meter reads the session's
/// record (who prompted the turn, the run) exactly as for the in-process
/// agent's own tool calls (`AgentLoop::with_tool_session`). Without it every
/// outside action here read as unattended background work, past the
/// session's per-run cap.
pub(super) fn session_request(
    user: macro_user_id::user_id::MacroUserIdStr<'static>,
    grant: &agent_session::domain::model::AgentSession,
) -> RequestContext {
    RequestContext::new(user).with_session(Some(grant.id.to_string()))
}

/// Admit only the explicitly configured egress origins and standard gateway hosts.
pub(super) fn configured_hosts(urls: &[&str]) -> anyhow::Result<Vec<String>> {
    use anyhow::Context as _;
    urls.iter()
        .map(|value| {
            let url = url::Url::parse(value).context("invalid internal MCP egress URL")?;
            Ok(url
                .host_str()
                .context("internal MCP egress URL needs a host")?
                .to_owned())
        })
        .collect()
}

/// Build the internal endpoint with per-request session authentication.
pub(super) fn router<A: AgentSessionRepo + 'static>(
    authority: Arc<A>,
    hosts: Vec<String>,
    tools: InternalTools,
) -> Router {
    let mut hosts = hosts;
    hosts.extend([
        "localhost".into(),
        "127.0.0.1".into(),
        "gateway.macro.com".into(),
        "dev-gateway.macro.com".into(),
    ]);
    let mut config = StreamableHttpServerConfig::default().with_allowed_hosts(hosts);
    config.legacy_session_mode = false;
    config.json_response = true;
    let server = StreamableHttpService::new(
        move || Ok(tools.clone()),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    Router::new()
        .nest_service("/mcp/internal", server)
        .layer(middleware::from_fn_with_state(authority, authenticate))
}

async fn authenticate(session: AuthenticatedSession, mut request: Request, next: Next) -> Response {
    request.extensions_mut().insert(session);
    next.run(request).await
}

#[derive(Clone)]
pub(super) struct InternalTools {
    pub(super) service: Arc<dyn SessionPullRequests>,
    pub(super) tasks: Arc<dyn SessionTasks>,
    pub(super) code_mode: Option<Arc<dyn SessionCodeMode>>,
    pub(super) cognition: Option<Arc<dyn Cognition>>,
    pub(super) reviews: Arc<OnceLock<ReviewService>>,
    pub(super) gate: Arc<dyn agent_inmem::domain::tool_gate::NativeToolGate>,
    /// Macro app origin, for links back to the calling session.
    pub(super) app_url: Arc<str>,
    /// Where a routine draft's session hands its routine back; `None` where
    /// routines are not scheduled here.
    pub(super) drafts: Option<Arc<dyn routine_drafts::DraftSubmissions>>,
}

impl InternalTools {
    /// Whether `grant`'s session may hand a routine draft back here.
    fn drafts_for(
        &self,
        grant: &AgentSession,
    ) -> Option<Arc<dyn routine_drafts::DraftSubmissions>> {
        self.drafts
            .clone()
            .filter(|_| routine_drafts::drafts_a_routine(grant))
    }

    /// A draft's hand-back, as the session's owner: the session is the
    /// authenticated one, never one the arguments name.
    async fn submit_draft(
        &self,
        grant: &AgentSession,
        request: CallToolRequestParams,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let Some(drafts) = self.drafts_for(grant) else {
            return Ok(CallToolResult::error(vec![ContentBlock::text(
                "SubmitRoutineDraft is only for a session drafting a routine.",
            )]));
        };
        let owner = grant
            .owner_user()
            .map_err(|error| rmcp::ErrorData::invalid_request(error.to_string(), None))?;
        // It always runs as the owner the draft is for: an actor choice a
        // client adds anyway changes nothing.
        let mut arguments = request.arguments.unwrap_or_default();
        arguments.remove(ai_toolset::actor::ACTING_AS);
        let result = routine_drafts::toolset()
            .try_tool_call(
                routine_drafts::DraftToolContext {
                    drafts,
                    session: grant.clone(),
                },
                session_request(owner.clone(), grant),
                &request.name,
                &serde_json::Value::Object(arguments),
            )
            .await
            .map_err(|error| rmcp::ErrorData::invalid_params(error.to_string(), None))?;
        Ok(match result {
            Ok(value) => CallToolResult::success(vec![ContentBlock::text(value.to_string())]),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error.description)]),
        })
    }
}

impl ServerHandler for InternalTools {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::new(ServerCapabilities::builder().enable_tools().build());
        info.server_info = rmcp::model::Implementation::new(
            agent_harness::domain::model::INTERNAL_MCP_NAME,
            env!("CARGO_PKG_VERSION"),
        )
        .with_title("Macro Internal MCP");
        info.instructions = Some(prompt::pull_requests::internal_mcp_instructions());
        info.instructions.as_mut().expect("instructions are set").push_str(
            " macro_internal.PresentReview presents editable email/calendar draft stacks or questions through the shared session stream. It completes immediately as Presented to the user and never waits for approval. Later account-holder decisions deliver typed review.decided and review.settled system events. GetReview reads saved drafts and outcomes by reviewId. DecideReview uses the same claim/execute path and requires a real request from the review’s account holder in the current turn; system notifications never authorize decisions. After presenting an import plan, ask \"Should I kick it off?\"; when the review’s account holder says yes, submit it with macro_internal.DecideReview. macro_internal.ShowView shows the person a rendered view (cards, lists, timelines) in the chat; read its format with macro_internal.ReadViewFormat first. These tools are available even when code mode is disabled.",
        );
        if self.code_mode.is_some() {
            info.instructions.as_mut().expect("instructions are set").push_str(
                " macro_internal.ExecuteCode, macro_internal.DescribeCodeTools and macro_internal.ReadCodeDocs are available directly, without tool search. Follow their descriptions for the JavaScript main module, SDK entity indexes and symbol references, and persistent review workflow. Reuse indexes and references already in context.",
            );
        }
        info
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<ListToolsResult, rmcp::ErrorData> {
        let mut tools = listed_tools(self.code_mode.is_some() && !asks_for_direct_tools(&context));
        if authenticated(&context)
            .is_some_and(|AuthenticatedSession(grant)| self.drafts_for(grant).is_some())
        {
            tools.extend(draft_tools());
        }
        Ok(ListToolsResult {
            tools,
            ..Default::default()
        })
    }

    async fn call_tool(
        &self,
        mut request: CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResponse, rmcp::ErrorData> {
        let AuthenticatedSession(grant) = authenticated(&context).ok_or_else(|| {
            rmcp::ErrorData::invalid_request("Missing session authorization", None)
        })?;
        if request.name == SUBMIT_ROUTINE_DRAFT {
            return self.submit_draft(grant, request).await.map(Into::into);
        }
        // Resolve actor choices from a user-owned session and its verified turn.
        // Sessions owned by anything else have no account authority.
        let owner = grant
            .owner_user()
            .map_err(|error| rmcp::ErrorData::invalid_request(error.to_string(), None))?;
        // The chat AI and the sandboxed coder work on direct tools only: a
        // client that asked for them (an opencode chat runner) or a managed
        // sandbox is never given code mode, listed or called.
        if asks_for_direct_tools(&context) && CODE_MODE_TOOLS.contains(&request.name.as_ref()) {
            return Ok(CallToolResult::error(vec![ContentBlock::text(format!(
                "{} is not available here. Use the workspace tools directly.",
                request.name
            ))])
            .into());
        }
        let mut acting_user = owner.clone();
        if !matches!(
            request.name.as_ref(),
            "ExecuteCode" | "DescribeCodeTools" | "ReadCodeDocs"
        ) && !agent_code_mode::inbound::reviews::WITHOUT_ACTOR.contains(&request.name.as_ref())
        {
            let arguments = serde_json::Value::Object(request.arguments.take().unwrap_or_default());
            let (_, cleaned) = match ai_toolset::actor::ToolActor::take(&arguments) {
                Ok(selection) => selection,
                Err(error) => {
                    return Ok(
                        CallToolResult::error(vec![ContentBlock::text(error.to_string())]).into(),
                    );
                }
            };
            use agent_inmem::domain::tool_gate::NativeToolVerdict;
            match self
                .gate
                .check(grant.id, request.name.as_ref(), &arguments)
                .await
            {
                NativeToolVerdict::RunAs(user) | NativeToolVerdict::RunApproved(user) => {
                    acting_user = user;
                }
                NativeToolVerdict::Refuse(reason) => {
                    return Ok(CallToolResult::error(vec![ContentBlock::text(reason)]).into());
                }
                NativeToolVerdict::Run => {}
            }
            request.arguments = cleaned.as_object().cloned();
        }
        let review_tools = agent_code_mode::inbound::reviews::toolset();
        if review_tools.tools.contains_key(request.name.as_ref()) {
            let service = self.reviews.get().ok_or_else(|| {
                rmcp::ErrorData::internal_error("Review service is unavailable", None)
            })?;
            let result = review_tools
                .try_tool_call(
                    ReviewToolContext {
                        service: service.clone(),
                        session: grant.clone(),
                    },
                    session_request(acting_user.clone(), &grant).with_genai_telemetry(false),
                    &request.name,
                    &serde_json::Value::Object(request.arguments.unwrap_or_default()),
                )
                .await
                .map_err(|error| rmcp::ErrorData::invalid_params(error.to_string(), None))?;
            let result = match result {
                Ok(value) => crate::mcp_result::structured(value),
                Err(error) => CallToolResult::error(vec![ContentBlock::text(error.description)]),
            };
            return Ok(result.into());
        }
        if let Some(code_mode) = &self.code_mode {
            let tools = agent_code_mode::inbound::toolset::toolset();
            if tools.tools.contains_key(request.name.as_ref()) {
                // The session actor meters the outer MCP call. Only SDK calls
                // bypass ACP and retain the toolset's own telemetry.
                let mut request_context =
                    session_request(acting_user.clone(), &grant).with_genai_telemetry(false);
                request_context.cancel = context.ct.clone();
                let result = tools
                    .try_tool_call(
                        CodeModeToolContext {
                            service: code_mode.clone(),
                            session: grant.clone(),
                            cognition: self.cognition.clone(),
                        },
                        request_context,
                        &request.name,
                        &serde_json::Value::Object(request.arguments.unwrap_or_default()),
                    )
                    .await
                    .map_err(|error| rmcp::ErrorData::invalid_params(error.to_string(), None))?;
                let result = match result {
                    // A failed program is a completed execution with a receipt.
                    // MCP errors discard structured content in some runtimes.
                    Ok(value) => code_result(value),
                    Err(error) => {
                        CallToolResult::error(vec![ContentBlock::text(error.description)])
                    }
                };
                return Ok(result.into());
            }
        }
        let result = toolset()
            .try_tool_call(
                SessionToolContext {
                    service: self.service.clone(),
                    tasks: self.tasks.clone(),
                    session: grant.id,
                    session_url: format!(
                        "{}/app/agent/{}",
                        self.app_url.trim_end_matches('/'),
                        grant.id
                    ),
                },
                session_request(acting_user.clone(), &grant),
                &request.name,
                &serde_json::Value::Object(request.arguments.unwrap_or_default()),
            )
            .await
            .map_err(|error| match error {
                ai_toolset::ToolSetError::Deserialization(error) => {
                    rmcp::ErrorData::invalid_params(error.to_string(), None)
                }
                ai_toolset::ToolSetError::NotFound(message) => {
                    rmcp::ErrorData::resource_not_found(message, None)
                }
            })?;
        let result = match result {
            Ok(value) => CallToolResult::success(vec![ContentBlock::text(value.to_string())]),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error.description)]),
        };
        Ok(result.into())
    }
}

/// The receipt as structured content, which Macro's own agent reads with its
/// `modelMedia`; other clients read the text and image blocks, so the pixels
/// reach them as images rather than base64 text.
fn code_result(value: serde_json::Value) -> CallToolResult {
    let mut text = value.clone();
    let media = text
        .as_object_mut()
        .and_then(|object| object.remove("modelMedia"));
    let mut content = vec![ContentBlock::text(text.to_string())];
    for image in media
        .as_ref()
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(data) = image.get("data").and_then(serde_json::Value::as_str) {
            content.push(ContentBlock::image(data, "image/png"));
        }
    }
    let mut result = CallToolResult::success(content);
    result.structured_content = Some(value);
    crate::mcp_result::make_spec_valid(&mut result);
    result
}
