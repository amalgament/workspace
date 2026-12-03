use crate::public_mcp::agent_actions::{Admitted, AgentActions, shown_refusal};
use crate::public_mcp::in_app::InAppDeleteApprovals;
use crate::public_mcp::analytics::{
    McpAnalytics, McpAnalyticsEvent, McpClientSignals, ToolCallOutcome,
};
use crate::public_mcp::connections::McpConnections;
use crate::public_mcp::held_deletes::{DeleteAdmission, DeleteApprovals};
use crate::public_mcp::markdown_images::MarkdownImageResolver;
use crate::public_mcp::tool_response::tool_result_with_media;
use agent_code_mode::{domain::UserCodeMode, inbound::toolset::UserCodeModeToolContext};
use agent_inmem::domain::tool_mode::ToolMode;
use ai_toolset::ToolCaller;
use ai_toolset::{AsyncToolCollection, RequestContext, ToolSet};
use cognition::domain::Cognition;
use macro_user_id::user_id::MacroUserIdStr;
use rmcp::{
    handler::server::ServerHandler,
    model::{
        CallToolResult, ContentBlock, Icon, InitializeRequestParams, InitializeResult,
        ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
        ToolAnnotations,
    },
};
use std::{sync::Arc, time::Instant};

/// Maps our protocol-agnostic annotations onto the MCP wire representation.
///
/// [`ToolKind`](ai_toolset::ToolKind) collapses `readOnlyHint`/`destructiveHint`
/// into one choice, so this is the only place the two booleans are derived —
/// they can never disagree.
fn mcp_annotations(annotations: &ai_toolset::ToolAnnotations) -> ToolAnnotations {
    ToolAnnotations::with_title(annotations.title)
        .read_only(annotations.kind.read_only_hint())
        .destructive(annotations.kind.destructive_hint())
        .idempotent(annotations.idempotent)
        .open_world(annotations.open_world)
}

fn definitions<Context>(toolset: &AsyncToolCollection<Context>) -> impl Iterator<Item = Tool> + '_ {
    toolset.tools.iter().map(|(key, value)| {
        Tool::new(
            key.to_owned(),
            value.description.to_owned(),
            Arc::new(value.input_schema.clone()),
        )
        .with_title(value.annotations.title)
        .annotate(mcp_annotations(&value.annotations))
    })
}

/// A tool context that runs its tools for the caller the request authenticated.
pub trait CalledBy {
    /// Run mutating tools for `caller`, still on the authenticated user's behalf.
    fn called_by(self, caller: &ToolCaller) -> impl Future<Output = Self> + Send;
}

impl CalledBy for ai_tools::ToolServiceContext {
    async fn called_by(self, caller: &ToolCaller) -> Self {
        self.for_caller(caller).await
    }
}

impl CalledBy for () {
    async fn called_by(self, _caller: &ToolCaller) -> Self {}
}

/// Code mode: `tools/list` is the SDK entrypoints only.
pub struct CodeModeSurface {
    /// `ExecuteCode`, `DescribeCodeTools` and `ReadCodeDocs`.
    pub tools: Arc<AsyncToolCollection<UserCodeModeToolContext>>,
    /// User-scoped execution.
    pub service: Arc<dyn UserCodeMode>,
    /// Jev, for selecting documentation by task.
    pub cognition: Option<Arc<dyn Cognition>>,
}

/// MCP server handler that extracts authenticated user identity from HTTP
/// request parts injected by rmcp's `StreamableHttpService`.
#[allow(
    dead_code,
    reason = "fields used via ServerHandler trait impl dispatched by rmcp"
)]
pub struct AuthenticatedToolService<Context> {
    toolset: Arc<AsyncToolCollection<Context>>,
    context: Context,
    /// Base URL of the Macro web app used to build links to Macro items in MCP
    /// responses (e.g. `https://macro.com`). Resolved at startup from `AppServiceUrl`.
    item_base_url: String,
    /// Browser-facing static file base for the links in authorized channel
    /// reads (`StaticFilePublicUrl`).
    static_file_base_url: url::Url,
    /// In-network static file base this service reads inline images from;
    /// the public base unless set with `with_static_file_fetch_url`.
    static_file_fetch_url: url::Url,
    /// Present when this deployment can run code.
    code_mode: Option<Arc<CodeModeSurface>>,
    /// Records sessions and tool calls to product analytics.
    analytics: McpAnalytics,
    /// Charges agent writes and enforces rate limits; off unless configured.
    agent_actions: Arc<AgentActions>,
    /// Connected apps' actions (`ReadConnection`, `CallConnection`,
    /// `DescribeConnection`),
    /// when this deployment has a connections provider.
    connections: Option<Arc<McpConnections>>,
    /// Whether an in-app session's delete was approved on its egress card;
    /// without it such a delete is refused.
    in_app_deletes: Option<Arc<dyn InAppDeleteApprovals>>,
    /// Holds deletes for the person's approval in the workspace; without
    /// it a delete is refused with a pointer to the workspace.
    held_deletes: Option<Arc<dyn DeleteApprovals>>,
}

impl<Context> AuthenticatedToolService<Context> {
    /// Server instructions for the AI editing state this process runs
    /// (`AI_EDITING_MODE`): they name only tools the server lists.
    fn instructions_for_ai_editing(instructions: String) -> String {
        ai_tools::editing_mode::guidance_for(
            ai_tools::editing_mode::ai_editing_mode(),
            &instructions,
        )
    }

    /// Creates a new authenticated tool service.
    pub fn new(
        toolset: Arc<AsyncToolCollection<Context>>,
        context: Context,
        item_base_url: String,
        static_file_base_url: url::Url,
        analytics: McpAnalytics,
    ) -> Self {
        Self {
            toolset,
            context,
            item_base_url,
            static_file_fetch_url: static_file_base_url.clone(),
            static_file_base_url,
            code_mode: None,
            analytics,
            agent_actions: Arc::new(AgentActions::off()),
            connections: None,
            in_app_deletes: None,
            held_deletes: None,
        }
    }

    /// Run an in-app session's delete once its egress card was approved.
    pub fn with_in_app_deletes(
        mut self,
        in_app_deletes: Option<Arc<dyn InAppDeleteApprovals>>,
    ) -> Self {
        self.in_app_deletes = in_app_deletes;
        self
    }

    /// Hold deletes for the person's approval instead of refusing them.
    pub fn with_held_deletes(mut self, held_deletes: Option<Arc<dyn DeleteApprovals>>) -> Self {
        self.held_deletes = held_deletes;
        self
    }

    /// Offer connected apps' actions, in every mode and to every client.
    pub fn with_connections(mut self, connections: Option<Arc<McpConnections>>) -> Self {
        self.connections = connections;
        self
    }

    /// Read inline channel images from this in-network base instead of the
    /// public one the links are stamped with.
    pub fn with_static_file_fetch_url(mut self, fetch: url::Url) -> Self {
        self.static_file_fetch_url = fetch;
        self
    }

    /// Charge agent writes and limit calls, shared by every request's service.
    pub fn with_agent_actions(mut self, agent_actions: Arc<AgentActions>) -> Self {
        self.agent_actions = agent_actions;
        self
    }

    /// Offer code mode to every client that accepts it.
    pub fn with_code_mode(mut self, code_mode: Arc<CodeModeSurface>) -> Self {
        self.code_mode = Some(code_mode);
        self
    }

    fn tool_definitions(&self) -> Vec<Tool> {
        definitions(&self.toolset).collect()
    }

    /// Tools listed for a mode. Code mode lists its own tools (`ExecuteCode`,
    /// `DescribeCodeTools`, `ReadCodeDocs`); with `direct_too` (a person's own
    /// MCP client) the direct tools are listed beside them, as in standard
    /// mode.
    fn tool_definitions_for(&self, mode: ToolMode, direct_too: bool) -> Vec<Tool> {
        match (mode, &self.code_mode) {
            (ToolMode::Code, Some(code_mode)) => {
                let mut tools: Vec<Tool> = definitions(&code_mode.tools).collect();
                if direct_too {
                    tools.extend(self.tool_definitions());
                }
                tools
            }
            _ => self.tool_definitions(),
        }
    }

    /// Whether this request may list and call the direct tools in code mode:
    /// a person's own MCP client (OAuth), whose prompt before each call is
    /// the person's approval (owner decision, 2026-11-20). A program inside
    /// `ExecuteCode` cannot reach a change that tells people outside the
    /// workspace except `sendConfirmed`/`createConfirmed`, which hold, so the
    /// direct tool is how such a client invites, updates an event or
    /// publishes (owner decision, 2026-11-26). Agents and API keys keep
    /// code mode alone.
    fn direct_tools_in_code_mode(extensions: &rmcp::model::Extensions) -> bool {
        caller(extensions).is_ok_and(|caller| person_asks_first(&caller))
    }

    /// The mode for one request: code mode wherever this deployment can run
    /// code, except for ChatGPT, whose plugin directory refuses generic
    /// executors.
    fn tool_mode(&self, extensions: &rmcp::model::Extensions) -> ToolMode {
        if self.code_mode.is_none()
            || caller(extensions).is_ok_and(|caller| may_be_chatgpt(&caller))
        {
            ToolMode::Standard
        } else {
            ToolMode::Code
        }
    }

    fn authenticated_user_id(
        extensions: &rmcp::model::Extensions,
    ) -> Result<MacroUserIdStr<'static>, rmcp::ErrorData> {
        extensions
            .get::<http::request::Parts>()
            .and_then(|parts| parts.extensions.get::<MacroUserIdStr<'static>>().cloned())
            .ok_or_else(|| {
                rmcp::ErrorData::internal_error("missing user identity — is auth configured?", None)
            })
    }

    fn client_signals(extensions: &rmcp::model::Extensions) -> McpClientSignals {
        McpClientSignals::from_request_parts(extensions.get::<http::request::Parts>())
    }
}

/// The caller the bearer middleware authenticated the request as. Every
/// authenticated request carries one; there is no default to fall back to.
/// Nothing the request says for itself (headers, arguments) can name a bot.
/// Whether this caller's person approves each call themselves: a person's
/// own MCP client signed in with OAuth asks them before it calls (owner
/// decision, 2026-11-20). An API key or an agent never does.
fn person_asks_first(caller: &ToolCaller) -> bool {
    matches!(caller, ToolCaller::McpClient { .. })
}

/// Whether this call came through a managed session's egress, which already
/// held it for its person's card in its turn (`agent_egress`: every outward
/// call waits for a card, in every turn, and none runs outside a turn). Only
/// the egress signs an agent token with a session (`agent_session_id`, read
/// into [`mcp_auth_proxy::inbound::middleware::ManagedAgentSession`]); a
/// code-mode token or an agent teammate's own key carries none, so their
/// outward calls are still held here.
fn egress_carded(extensions: &rmcp::model::Extensions, caller: &ToolCaller) -> bool {
    matches!(caller, ToolCaller::Agent(_))
        && extensions
            .get::<http::request::Parts>()
            .is_some_and(|parts| {
                parts
                    .extensions
                    .get::<mcp_auth_proxy::inbound::middleware::ManagedAgentSession>()
                    .is_some()
            })
}

/// A call that leaves the workspace when nobody's client asked them first:
/// every outward Macro tool (`sends_outward`) and every connected-app call
/// through `CallConnection`, whose action is not proven to only read.
fn outward_without_person(tool: &str, arguments: &serde_json::Value) -> bool {
    tool == crate::public_mcp::connections::CALL_CONNECTION
        || agent_egress::domain::approval::sends_outward(
            agent_egress::domain::approval::MACRO_SERVER_SLUG,
            tool,
            arguments,
        )
}

/// Told when an outward call needs the person's approval and this server
/// cannot hold it.
const NO_ONE_TO_ASK: &str = "Nothing was sent: this reaches people outside the workspace, and this credential (an API key or an agent) has no person to approve it. Ask the person to do it themselves in the workspace.";

fn caller(extensions: &rmcp::model::Extensions) -> Result<ToolCaller, rmcp::ErrorData> {
    extensions
        .get::<http::request::Parts>()
        .and_then(|parts| parts.extensions.get::<ToolCaller>().cloned())
        .ok_or_else(|| {
            rmcp::ErrorData::internal_error("missing tool caller — is auth configured?", None)
        })
}

/// Tools ChatGPT is never offered: generic code executors, which OpenAI's
/// app directory refuses. ChatGPT does get the coding agent tools
/// (`DispatchCodingAgent`, `CreateAgentSession`, `ManageAgentSession`; owner
/// decision 2026-11-19); a build submitted to the directory may need to hide
/// them again.
const HIDDEN_FROM_CHATGPT: [&str; 2] = ["BashCodeExecution", "TextEditorCodeExecution"];

/// Whether an OAuth caller might be ChatGPT: registered under its name, or
/// holding a token with no recorded client, which gets ChatGPT's surface until
/// the next refresh records one. The name is self-reported, which is fine here:
/// this picks how tools are presented and grants nothing. A client naming
/// itself ChatGPT trades code mode for the direct native tools, which reach
/// the same data the SDK does, and loses the tools above.
fn may_be_chatgpt(caller: &ToolCaller) -> bool {
    match caller {
        ToolCaller::McpClient { name: None } => true,
        ToolCaller::McpClient { name: Some(name) } => name.eq_ignore_ascii_case("chatgpt"),
        ToolCaller::Agent(_) | ToolCaller::ApiKey => false,
    }
}

#[cfg(test)]
mod test;

/// The server instructions' shared rules, how the areas MCP clients write
/// into work (the SDK's `@agent` guidance), and how a page goes live on the
/// business's own subdomain.
fn mcp_instructions(base_url: &str) -> String {
    format!(
        "{}{}\n# Macro domains\n{}\n",
        prompt::mcp_instructions(base_url),
        agent_code_mode::domain::mcp_guides(),
        ai_tools::DOMAINS_GUIDE
    )
}

impl<Context> ServerHandler for AuthenticatedToolService<Context>
where
    Context: Clone + Send + Sync + MarkdownImageResolver + CalledBy + 'static,
{
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::new(ServerCapabilities::builder().enable_tools().build());
        let base_url = self.item_base_url.trim_end_matches('/');
        let brand = brand::brand();
        // `SERVER_NAME` stays the analytics key; clients see a brand-derived name.
        let server_name = format!("{}-tools", brand.name.to_lowercase().replace(' ', "-"));
        info.server_info = rmcp::model::Implementation::new(server_name, env!("CARGO_PKG_VERSION"))
            .with_title(brand.name.clone())
            .with_description(format!(
                "Search, read, and create content across documents, emails, and messages in {}.",
                brand.name
            ))
            // The brand's square icon, the large size of the web app's
            // favicon, so MCP clients show the server with our mark.
            .with_icons(vec![
                Icon::new(format!("{base_url}/app/favicon.png"))
                    .with_mime_type("image/png")
                    .with_sizes(vec!["512x512".to_owned()]),
            ]);
        info.instructions = Some(Self::instructions_for_ai_editing(format!(
            "This server provides tools for interacting with a user's {} workspace. \
             Use ContentSearch and NameSearch to find entities. \
             Use ReadContent and ReadMetadata for documents, ReadAgentSession for agent-session conversations. \
             Use ReadChannelMessages, ReadChannelThread, and ReadChannelMessageContext \
             to read channel messages and their attachments. Channel image attachments \
             include inline images when available; image and video attachments include \
             downloadable URLs. Use a video-capable tool to inspect video URLs. \
             Use CreateDocument to create new documents. \
             A table, list or tracker of records is a database: use QueryDatabase with CREATE DATABASE. \
             Use EditDocument to edit existing documents. \
             Use ListSkills to discover available skills, SearchSkills to find a skill by name, \
             and ReadSkill to read its full instructions before following them for the current request. \
             Use ListEntities to browse recent items.\n\n{}",
            brand.name,
            mcp_instructions(base_url),
        )));
        info
    }

    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<InitializeResult, rmcp::ErrorData> {
        let user_id = Self::authenticated_user_id(&context.extensions)?;
        // `initialize` is the only message that names the client, so it is
        // where sessions are counted per client.
        self.analytics.record(
            user_id.clone(),
            Self::client_signals(&context.extensions),
            McpAnalyticsEvent::Initialize {
                client_name: request.client_info.name.clone(),
                client_version: request.client_info.version.clone(),
                protocol_version: request.protocol_version.to_string(),
            },
        );
        if context.peer.peer_info().is_none() {
            context.peer.set_peer_info(request);
        }
        let mut info = self.get_info();
        if self.tool_mode(&context.extensions) == ToolMode::Code {
            let base_url = self.item_base_url.trim_end_matches('/');
            let direct = if Self::direct_tools_in_code_mode(&context.extensions) {
                format!(
                    "\n\n{}",
                    include_str!("direct_beside_code_instructions.md").trim()
                )
            } else {
                String::new()
            };
            info.instructions = Some(Self::instructions_for_ai_editing(format!(
                "{}{direct}\n\n{}",
                include_str!("code_mode_instructions.md").trim(),
                mcp_instructions(base_url),
            )));
        }
        Ok(info)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<ListToolsResult, rmcp::ErrorData> {
        let user_id = Self::authenticated_user_id(&context.extensions)?;
        let mode = self.tool_mode(&context.extensions);
        let mut tools =
            self.tool_definitions_for(mode, Self::direct_tools_in_code_mode(&context.extensions));
        // Listed in code mode too: `ExecuteCode` is refused to connected
        // agents, so this is their way to a connected app.
        if self.connections.is_some() {
            tools.extend(McpConnections::definitions());
        }
        if caller(&context.extensions).is_ok_and(|caller| may_be_chatgpt(&caller)) {
            tools.retain(|tool| !HIDDEN_FROM_CHATGPT.contains(&tool.name.as_ref()));
        }
        // Tools of a feature off for this person (`ai_toolset::hidden`);
        // calling one is refused by the tool itself.
        let hidden = ai_toolset::hidden::hidden_for(&user_id).await;
        ai_toolset::hidden::retain_visible(&mut tools, &hidden, |tool| tool.name.as_ref());
        self.analytics.record(
            user_id,
            Self::client_signals(&context.extensions),
            McpAnalyticsEvent::ToolsList {
                tool_count: tools.len(),
            },
        );

        Ok(ListToolsResult {
            tools,
            ..Default::default()
        })
    }

    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, rmcp::ErrorData> {
        let user_id = Self::authenticated_user_id(&context.extensions)?;
        let started = Instant::now();
        // Bounded: an unknown tool's name is whatever the client sent.
        let tool_name = request.name.chars().take(128).collect();

        let arguments = request
            .arguments
            .clone()
            .map(serde_json::Value::Object)
            .unwrap_or(serde_json::Value::Null);
        // A tool that writes to an outside app is charged once, by the
        // outside-action meter where it runs, not also as an agent write.
        let outside = ai_toolset::outside::meter().is_some()
            && self
                .toolset
                .tools
                .get(request.name.as_ref())
                .is_some_and(|tool| {
                    ai_toolset::outside::is_outside_action(&request.name, &tool.annotations)
                });
        // The workspace's own AI (an in-app session through the egress) is
        // charged as the in-process engine charges it, and its delete runs
        // on its approved egress card (`public_mcp::in_app`).
        let in_app = context
            .extensions
            .get::<http::request::Parts>()
            .and_then(|parts| {
                parts
                    .extensions
                    .get::<mcp_auth_proxy::inbound::middleware::ManagedAgentSession>()
            })
            .map(|session| agent_egress::domain::model::AgentSessionId::new_from_uuid(session.0));
        // Everyone else: a delete waits for the person's approval in the
        // workspace, when this server can hold it: rate limited like every
        // call, never charged as a write. So does an outward call (a send, an
        // invitation, public sharing, a connected-app call) from a caller
        // whose person is not there to be asked by their own client: an API
        // key or an agent. An in-app session never takes this path: its
        // deletes and outward calls are carded at the egress, so the
        // in-app branch below decides them.
        let person_present = caller(&context.extensions).is_ok_and(|caller| {
            person_asks_first(&caller) || egress_carded(&context.extensions, &caller)
        });
        let needs_approval = in_app.is_none()
            && (agent_egress::domain::approval::deletes(
                agent_egress::domain::approval::MACRO_SERVER_SLUG,
                request.name.as_ref(),
                &arguments,
            ) || (!person_present && outward_without_person(request.name.as_ref(), &arguments)));
        let held = self.held_deletes.as_ref().filter(|_| needs_approval);
        if needs_approval && held.is_none() && !person_present {
            return Ok(rmcp::model::CallToolResult::error(vec![ContentBlock::text(
                NO_ONE_TO_ASK.to_owned(),
            )])
            .into());
        }
        let admitted = if outside || held.is_some() {
            self.agent_actions.admit_rate_limited(user_id.as_ref())
        } else if let Some(session) = in_app {
            let deleting = agent_egress::domain::approval::deletes(
                agent_egress::domain::approval::MACRO_SERVER_SLUG,
                request.name.as_ref(),
                &arguments,
            );
            let approved = match (&self.in_app_deletes, deleting) {
                (Some(cards), true) => {
                    let request_id = serde_json::to_value(&context.id).unwrap_or_default();
                    cards
                        .approved(session, &request_id, request.name.as_ref(), &arguments)
                        .await
                }
                _ => false,
            };
            self.agent_actions
                .admit_in_app(user_id.as_ref(), request.name.as_ref(), &arguments, approved)
                .await
        } else {
            self.agent_actions
                .admit(user_id.as_ref(), request.name.as_ref(), &arguments)
                .await
        };
        let (outcome, result) = match (admitted, held) {
            (Admitted::Refuse(text), _) => (
                ToolCallOutcome::Refused(text),
                Ok(rmcp::model::CallToolResult::error(vec![
                    ContentBlock::text(shown_refusal(text)),
                ])),
            ),
            (Admitted::Run { action: _ }, Some(held)) => {
                let requester = context
                    .peer
                    .peer_info()
                    .map(|info| info.client_info.name.clone());
                match held
                    .admit(&user_id, request.name.as_ref(), &arguments, requester)
                    .await
                {
                    DeleteAdmission::RunTool => {
                        self.run_tool(user_id.clone(), request, &context, None, true)
                            .await
                    }
                    DeleteAdmission::RunRows(rows) => {
                        self.run_tool(user_id.clone(), request, &context, Some(rows.into()), true)
                            .await
                    }
                    DeleteAdmission::Answer { text, details } => {
                        let mut result =
                            rmcp::model::CallToolResult::error(vec![ContentBlock::text(text)]);
                        result.structured_content = Some(details);
                        (
                            ToolCallOutcome::Refused(
                                crate::public_mcp::held_deletes::HELD_FOR_APPROVAL,
                            ),
                            Ok(result),
                        )
                    }
                }
            }
            (Admitted::Run { action }, None) => {
                let (outcome, result) = self
                    .run_tool(user_id.clone(), request, &context, None, false)
                    .await;
                let succeeded = matches!(outcome, ToolCallOutcome::Success);
                // A write that did not complete is not charged.
                self.agent_actions
                    .finish(user_id.as_ref(), action, succeeded)
                    .await;
                (outcome, result)
            }
        };

        self.analytics.record(
            user_id,
            Self::client_signals(&context.extensions),
            McpAnalyticsEvent::ToolCall {
                tool_name,
                outcome,
                duration: started.elapsed(),
            },
        );
        // Every result leaves spec-valid, whichever path built it.
        result.map(|mut result| {
            crate::mcp_result::make_spec_valid(&mut result);
            result.into()
        })
    }
}

impl<Context> AuthenticatedToolService<Context>
where
    Context: Clone + Send + Sync + MarkdownImageResolver + CalledBy + 'static,
{
    /// Runs one tool call and classifies how it ended, for analytics.
    async fn run_tool(
        &self,
        user_id: MacroUserIdStr<'static>,
        request: rmcp::model::CallToolRequestParams,
        context: &rmcp::service::RequestContext<rmcp::RoleServer>,
        approved_deletes: Option<Arc<[uuid::Uuid]>>,
        held_approved: bool,
    ) -> (
        ToolCallOutcome,
        Result<rmcp::model::CallToolResult, rmcp::ErrorData>,
    ) {
        // A connected agent the person runs live.
        let mut request_context = RequestContext::new(user_id.clone()).with_attended(true);
        if let Some(rows) = approved_deletes {
            request_context = request_context.with_approved_deletes(rows);
        }
        let caller = match caller(&context.extensions) {
            Ok(caller) => caller,
            Err(error) => return (ToolCallOutcome::InvalidRequest, Err(error)),
        };

        // A person's own MCP client (OAuth) asks them before each call it
        // makes, with the call's arguments (owner decision, 2026-11-20), so a
        // direct call is theirs to have approved. An API key or an agent (a
        // session's sandbox, an agent teammate) carries no person's approval
        // of its own: only a held call the person approved in the workspace.
        request_context.person_approved = person_asks_first(&caller)
            || egress_carded(&context.extensions, &caller)
            || held_approved;
        if may_be_chatgpt(&caller) && HIDDEN_FROM_CHATGPT.contains(&request.name.as_ref()) {
            return (
                ToolCallOutcome::InvalidRequest,
                Err(rmcp::ErrorData::resource_not_found(
                    format!("tool {} not found", request.name),
                    None,
                )),
            );
        }

        if let Some(connections) = &self.connections
            && McpConnections::serves(&request.name)
        {
            let arguments = request
                .arguments
                .map(serde_json::Value::Object)
                .unwrap_or_else(|| serde_json::json!({}));
            return connections
                .call_tool(&user_id, &request.name, arguments)
                .await;
        }

        let mode = self.tool_mode(&context.extensions);
        if mode == ToolMode::Code
            && !Self::direct_tools_in_code_mode(&context.extensions)
            && !self
                .code_mode
                .as_ref()
                .is_some_and(|code_mode| code_mode.tools.tools.contains_key(request.name.as_ref()))
        {
            return (
                ToolCallOutcome::InvalidRequest,
                Err(rmcp::ErrorData::resource_not_found(
                    format!(
                        "tool {} is not available in code mode: call ExecuteCode with the SDK \
                         instead (DescribeCodeTools lists what it can do)",
                        request.name
                    ),
                    None,
                )),
            );
        }

        let Some(arguments) = request.arguments.map(serde_json::Value::Object) else {
            return (
                ToolCallOutcome::InvalidRequest,
                Err(rmcp::ErrorData::invalid_params("No params provided", None)),
            );
        };

        if let Some(code_mode) = &self.code_mode
            && code_mode.tools.tools.contains_key(request.name.as_ref())
        {
            if mode != ToolMode::Code {
                return (
                    ToolCallOutcome::InvalidRequest,
                    Err(rmcp::ErrorData::resource_not_found(
                        format!("tool {} not found", request.name),
                        None,
                    )),
                );
            }
            request_context.cancel = context.ct.clone();
            let result = match code_mode
                .tools
                .try_tool_call(
                    UserCodeModeToolContext {
                        session: context.extensions.get::<http::request::Parts>()
                            .and_then(|parts| parts.extensions.get::<mcp_auth_proxy::inbound::middleware::ManagedAgentSession>())
                            .map(|session| session.0),
                        service: code_mode.service.clone(),
                        cognition: code_mode.cognition.clone(),
                        caller,
                    },
                    request_context,
                    &request.name,
                    &arguments,
                )
                .await
            {
                Ok(result) => result,
                Err(error) => {
                    return (
                        ToolCallOutcome::InvalidRequest,
                        Err(rmcp::ErrorData::invalid_params(error.to_string(), None)),
                    );
                }
            };
            return match result {
                Ok(value) => (
                    ToolCallOutcome::Success,
                    Ok(crate::mcp_result::structured(value)),
                ),
                // A failed program is a completed execution with a receipt.
                Err(error) => (
                    ToolCallOutcome::ToolError,
                    Ok(CallToolResult::error(vec![ContentBlock::text(
                        error.description,
                    )])),
                ),
            };
        }

        let result = match self
            .toolset
            .try_tool_call(
                self.context.clone().called_by(&caller).await,
                request_context,
                &request.name,
                &arguments,
            )
            .await
        {
            Ok(result) => result,
            Err(ai_toolset::ToolSetError::Deserialization(error)) => {
                return (
                    ToolCallOutcome::InvalidRequest,
                    Err(rmcp::ErrorData::parse_error(error.to_string(), None)),
                );
            }
            Err(ai_toolset::ToolSetError::NotFound(message)) => {
                return (
                    ToolCallOutcome::InvalidRequest,
                    Err(rmcp::ErrorData::resource_not_found(message, None)),
                );
            }
        };

        match result {
            Ok(value) => (
                ToolCallOutcome::Success,
                Ok(tool_result_with_media(
                    &self.context,
                    &user_id,
                    &request.name,
                    crate::public_mcp::tool_response::StaticFileBases {
                        public: &self.static_file_base_url,
                        fetch: &self.static_file_fetch_url,
                    },
                    value,
                )
                .await),
            ),
            Err(error) => (
                ToolCallOutcome::ToolError,
                Ok(rmcp::model::CallToolResult::error(vec![
                    ContentBlock::text(error.description),
                ])),
            ),
        }
    }
}
