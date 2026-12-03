#![recursion_limit = "256"]

use agent_session::inbound::toolset::{ReadAgentSession, coding_agent_toolset};
use ai_toolset::AsyncToolCollection;
mod frontend_compat;

use ai_toolset::schema::{FrontendSchemas, ToolSchemaGenerator, frontend_schemas_builder};

#[cfg(test)]
mod test;

mod build_context;
pub mod contact_properties;
pub mod crm_csv_files;
mod deferred;
mod display_results;
pub mod editing_mode;
pub mod email_attachments;
mod import_channels;
pub mod import_crm;
mod import_jobs;
pub mod import_mapped;
pub mod import_one_time;
pub mod import_purchases;
mod import_trackers;
mod import_workspace;
mod list_workers;
mod mcp_app_catalog;
pub mod memory;
pub mod prospecting_outlets;
mod schemas;
pub mod search;
mod search_tools;
mod self_knowledge;
pub mod serde_utils;
mod team_admin_writes;
mod tool_context;
pub mod user_tool_review;
pub mod workspace_map;

pub use anthropic::toolset::AnthropicToolContext;
use anthropic::toolset::anthropic_toolset;
use bots::inbound::toolset::bot_toolset;
use calendar_events::inbound::team_toolset::team_calendar_toolset;
use calendar_events::inbound::toolset::{calendar_toolset, mcp_toolset as calendar_mcp_toolset};
use calendar_scheduling::inbound::toolset::{
    booking_link_toolset, booking_management_toolset, mcp_toolset as booking_link_mcp_toolset,
};
use call::inbound::toolset::call_toolset;
use channels::inbound::toolset::channel_toolset;
use cognition::inbound::toolset::cognition_toolset;
use crm::inbound::toolset::{crm_stage_toolset, crm_toolset, pipelines::pipeline_toolset};
use database_webhooks::inbound::toolset::database_webhook_toolset;
use databases::inbound::toolset::{databases_read_only_toolset, databases_toolset};
use databases_sql::toolset::{QueryDatabase, databases_sql_toolset};
use display_results::DisplayResults;
use documents::inbound::toolset::document_toolset;
use email::inbound::toolset::{email_toolset, mcp_toolset as email_mcp_toolset};
use favorites::inbound::toolset::favorites_toolset;
use import::inbound::toolset::import_toolset;
use initiative::inbound::toolset::initiative_toolset;
use mcp_client::inbound::toolset::mcp_server_toolset;
use messages::inbound::toolset::message_toolset;
use notification::inbound::ai_tool::{item_notification_preference_toolset, notification_toolset};
use projects::inbound::toolset::{project_toolset, trash_toolset};
use properties::inbound::toolset::properties_toolset;
use schemas::read;
use search_tools::{LoadTools, SearchTools};
use self_knowledge::SelfKnowledge;
use skills::inbound::toolset::skill_toolset;
use soup::inbound::toolset::{ListEntities, SoupToolContext};
use std::sync::Arc;
use teams::inbound::toolset::{
    team_access_link_toolset, team_access_review_toolset, team_admin_toolset, team_toolset,
};

#[cfg(any(test, feature = "test-support"))]
pub use build_context::build_anthropic_tool_context_test;
pub use build_context::{
    build_anthropic_tool_context, build_cognition_tool_context, build_content_tool_context,
    build_image_generator_from_env, build_prospecting_tool_context,
    build_tool_service_context_from_env, build_web_search_provider_from_env,
    image_generation_configured, unavailable_prospecting_tool_context,
};
pub use build_context::{unsubscribe_public_base, with_unsubscribe_links};
/// How a page goes live on the business's own subdomain, for prompts and
/// MCP server instructions.
pub use customer_domains::inbound::toolset::DOMAINS_NOTE as DOMAINS_GUIDE;
pub use deferred::{DeferredToolSet, deferred_tools};
pub use import_jobs::{IMPORT_JOBS_HANDOVER_TIMEOUT, ImportJobs};
pub use mcp_app_catalog::{
    PipedreamMcpAppCatalog, canvas_artifacts_rollout, canvas_artifacts_rollout_from_env,
    connect_adapter, connect_complete_url, connections_client_from_env,
    connector_backends_from_env, macro_connect_rollout, pipedream_client_from_env,
};
pub use search::search_toolset;
pub use tool_context::{
    ChannelSideEffectClients, FormsToolConfig, MaybeToolEventBroker, NoOpCallRtcClient,
    NoOpConnectionService, NoOpNotificationIngress, NoOpNotificationService, NoOpTaskProperties,
    RequestContext, RoutineToolContext, TaskPropertiesAdapter, ToolActivityReadService,
    ToolBookingLinkService, ToolBookingLinkToolContext, ToolBookingManagementToolContext,
    ToolBotService, ToolBotToolContext, ToolCalendarMutationService, ToolCalendarReadService,
    ToolCalendarToolContext, ToolCallRecordQueryService, ToolCallService, ToolCallToolContext,
    ToolChannelEventDispatcher, ToolChannelMediaUploadToolContext, ToolChannelMessagesService,
    ToolChannelToolContext, ToolChatService, ToolChatToolContext, ToolCodeProjectsContext,
    ToolCodingAgentToolContext, ToolCognitionToolContext, ToolCommsService, ToolCrmService,
    ToolCrmStageService, ToolCrmStageToolContext, ToolCrmToolContext, ToolCrmTransferService,
    ToolCrmTransferToolContext, ToolDashboardToolContext, ToolDashboardsService,
    ToolDatabaseWebhookToolContext, ToolDatabaseWebhooksService, ToolDatabasesService,
    ToolDatabasesSqlToolContext, ToolDatabasesToolContext, ToolDocumentService,
    ToolDocumentToolContext, ToolEmailService, ToolEmailToolContext,
    ToolEntityAccessManagementService, ToolEntityAccessService, ToolEntityCreator,
    ToolFavoritesService, ToolFavoritesToolContext, ToolForeignEntityService, ToolFormsToolContext,
    ToolFrecencyService, ToolGithubPullRequestService, ToolImageGenerationToolContext,
    ToolImportService, ToolImportToolContext, ToolInitiativeToolContext,
    ToolItemNotificationPreferenceToolContext, ToolMcpCodeProjectsContext, ToolMcpSelector,
    ToolMcpServerSharingToolContext, ToolMcpServerToolContext, ToolMessageToolContext,
    ToolNotificationService, ToolNotificationToolContext, ToolPipedreamConnection,
    ToolPipelineService, ToolPipelineToolContext, ToolPipelineWorkflows, ToolProjectService,
    ToolProjectToolContext, ToolPropertiesService, ToolPropertiesToolContext,
    ToolReadAgentSessionContext, ToolServiceContext, ToolSkillService, ToolSkillToolContext,
    ToolSoupService, ToolSystemPropertiesService, ToolTableEventPublisher, ToolTeamAdminService,
    ToolTeamAdminToolContext, ToolTeamCalendarService, ToolTeamCalendarToolContext,
    ToolTeamService, ToolTeamToolContext, ToolUserEmailService,
    ToolViewOnlyDatabasesSqlToolContext, build_activity_read_service,
    build_booking_link_tool_context, build_booking_management_tool_context, build_bot_tool_context,
    build_calendar_tool_context, build_channel_media_upload_tool_context,
    build_channel_tool_context_with_dispatcher, build_channel_tool_context_with_side_effects,
    build_channel_tool_context_without_side_effects, build_coding_agent_tool_context,
    build_crm_stage_tool_context, build_crm_tool_context, build_crm_transfer_tool_context,
    build_dashboard_tool_context, build_database_webhook_tool_context,
    build_databases_sql_tool_context, build_databases_tool_context, build_favorites_service,
    build_favorites_tool_context, build_forms_tool_context, build_image_generation_tool_context,
    build_import_repo, build_initiative_tool_context,
    build_item_notification_preference_tool_context, build_message_service_with_side_effects,
    build_message_service_without_side_effects, build_message_tool_context,
    build_pipeline_tool_context, build_project_tool_context, build_properties_service,
    build_properties_service_with_broker, build_properties_tool_context,
    build_read_agent_session_context, build_routine_tool_context, build_skill_tool_context,
    build_task_properties_adapter, build_team_admin_tool_context, build_team_calendar_tool_context,
    build_team_repository, build_team_tool_context,
};
pub use tool_context::{
    ToolAppShareRequests, ToolAppShares, ToolAppTasks, ToolAppsService, ToolAppsToolContext,
    ToolDomainsService, ToolDomainsToolContext, ToolPublishingService, ToolPublishingToolContext,
    build_apps_tool_context, build_domains_tool_context, build_publishing_tool_context,
};
pub use tool_context::{
    ToolConnectionToolContext, ToolConnectorToolContext, build_connection_tool_context,
    build_connector_tool_context,
};
pub use tool_context::{
    ToolCrmFeed, ToolCrmReviewToolContext, ToolWorkersData, build_crm_review_tool_context,
    build_worker_crm, build_workers_data,
};
pub use tool_context::{
    ToolCustomConnectionsService, ToolCustomConnectionsToolContext, ToolMcpWorkersToolContext,
    ToolWorkersService, ToolWorkersToolContext, build_custom_connections_tool_context,
    build_workers_tool_context,
};
pub use tool_context::{ToolSiteCaptureToolContext, build_site_capture_tool_context};
pub use tool_context::{ToolSiteStyleToolContext, build_site_style_tool_context};
pub use tool_context::{ToolTrashToolContext, build_trash_tool_context};
#[cfg(any(test, feature = "test-support"))]
pub use tool_context::{
    build_channel_media_upload_tool_context_test, build_image_generation_tool_context_test,
    no_op_schedule_context,
};
pub type AiToolSet = AsyncToolCollection<ToolServiceContext>;

/// Database-only capabilities for the in-app database assistant. This excludes
/// connectors and unrelated tools such as messaging and email.
pub fn database_tools() -> AiToolSet {
    AsyncToolCollection::new()
        .add_subtoolset::<ToolDatabasesToolContext>(databases_toolset())
        .add_subtoolset::<ToolDatabaseWebhookToolContext>(database_webhook_toolset())
        .add_subtoolset::<ToolDatabasesSqlToolContext>(databases_sql_toolset())
}

/// Discovery and QueryDatabase for live document answers. The SQL tool is
/// the one every host gets; here it runs over access capped at view, so the
/// access check refuses its writes even for a user who could edit.
pub fn database_read_only_tools() -> AiToolSet {
    AsyncToolCollection::new()
        .add_subtoolset::<ToolDatabasesToolContext>(databases_read_only_toolset())
        .add_tool::<QueryDatabase, ToolViewOnlyDatabasesSqlToolContext>()
}

pub struct ToolSetWithPrompt {
    pub toolset: Arc<AiToolSet>,
    /// The prompt with how each area of Macro works inline, generated from the
    /// SDK's `@agent` guidance.
    pub prompt: Box<dyn std::fmt::Display + Send + Sync>,
    /// The prompt for turns that route SDK entities, whose selected entities
    /// bring their guidance into the turn; [`Self::prompt`] on hosts that do
    /// not route.
    pub routed_prompt: Box<dyn std::fmt::Display + Send + Sync>,
    /// The tools a [`DeferredToolSet`] keeps out of every request; the prompt
    /// lists them. Empty on hosts that send every schema.
    pub deferred: Arc<[ai_toolset::SearchableTool]>,
}

impl ToolSchemaGenerator for ToolSetWithPrompt {
    fn register_schemas(
        &self,
        generator: &mut schemars::SchemaGenerator,
    ) -> Vec<ai_toolset::schema::FrontendToolEntry> {
        self.toolset.register_schemas(generator)
    }
}

/// The tools every host shares, before host-specific email, calendar and
/// discovery tools are added.
pub(crate) fn base_toolset() -> AiToolSet {
    AsyncToolCollection::new()
        .add_toolset(search_toolset())
        .add_tool::<SelfKnowledge, ToolServiceContext>()
        .add_tool::<ListEntities, SoupToolContext<ToolSoupService, ToolEmailService>>()
        .add_subtoolset::<ToolDocumentToolContext>(document_toolset())
        .add_subtoolset::<ToolImageGenerationToolContext>(
            image_generation::inbound::toolset::image_generation_toolset(),
        )
        .add_subtoolset::<ToolCognitionToolContext>(cognition_toolset())
        .add_subtoolset::<ToolProjectToolContext>(project_toolset())
        .add_subtoolset::<ToolTrashToolContext>(trash_toolset())
        .add_subtoolset::<ToolFavoritesToolContext>(favorites_toolset())
        .add_subtoolset::<ToolMessageToolContext>(message_toolset())
        .add_subtoolset::<ToolInitiativeToolContext>(initiative_toolset())
        .add_subtoolset::<ToolPropertiesToolContext>(properties_toolset())
        .add_subtoolset::<ToolCallToolContext>(call_toolset())
        .add_tool::<ReadAgentSession, ToolReadAgentSessionContext>()
        .add_tool::<agent_session::inbound::toolset::ReadAgentSessionSharing, ToolReadAgentSessionContext>()
        .add_tool::<agent_session::inbound::toolset::UpdateAgentSessionSharing, ToolReadAgentSessionContext>()
        .add_subtoolset::<ToolChannelToolContext>(channel_toolset())
        .add_subtoolset::<ToolBotToolContext>(bot_toolset())
        .add_subtoolset::<ToolTeamToolContext>(team_toolset())
        .add_subtoolset::<ToolCrmToolContext>(crm_toolset())
        .add_subtoolset::<ToolPipelineToolContext>(pipeline_toolset())
        .add_subtoolset::<ToolCrmReviewToolContext>(
            crm::inbound::toolset::reviews::crm_review_toolset(),
        )
        .add_subtoolset::<tool_context::ToolContactFieldsToolContext>(
            crm::inbound::toolset::contact_fields::contact_fields_toolset(),
        )
        .add_subtoolset::<ToolCrmTransferToolContext>(
            crm::inbound::toolset::transfer::crm_transfer_toolset(),
        )
        .add_subtoolset::<ToolDatabasesToolContext>(databases_toolset())
        .add_subtoolset::<ToolDatabaseWebhookToolContext>(database_webhook_toolset())
        .add_subtoolset::<ToolFormsToolContext>(forms::inbound::toolset::authoring_toolset())
        .add_subtoolset::<ToolDashboardToolContext>(dashboards::inbound::toolset::dashboard_toolset())
        .add_subtoolset::<content_scheduler::inbound::toolset::ContentToolContext>(
            content_scheduler::inbound::toolset::content_toolset(),
        )
        .add_subtoolset::<ToolAppsToolContext>(workspace_apps::inbound::toolset::apps_toolset())
        .add_subtoolset::<ToolPublishingToolContext>(
            app_publishing::inbound::toolset::publishing_toolset(),
        )
        .add_subtoolset::<ToolDomainsToolContext>(
            customer_domains::inbound::toolset::domains_toolset(),
        )
        .add_subtoolset::<ToolSiteStyleToolContext>(
            site_style::inbound::toolset::site_style_toolset(),
        )
        .add_subtoolset::<ToolSiteCaptureToolContext>(
            site_capture::inbound::toolset::site_capture_toolset(),
        )
        .add_subtoolset::<ToolDatabasesSqlToolContext>(databases_sql_toolset())
        .add_subtoolset::<ToolSkillToolContext>(skill_toolset())
        .add_subtoolset::<AnthropicToolContext>(anthropic_toolset())
        .add_subtoolset::<web_search::inbound::toolset::WebToolContext>(
            web_search::inbound::toolset::web_toolset(),
        )
}

/// The host a toolset is assembled for.
///
/// Hosts differ on two axes. First, whether something finishes a deferred
/// user tool for them: [`AiHost::Chat`] has the composer card after the
/// turn and [`AiHost::AgentSession`] the review elicitation in it, so those
/// two register `SendEmail` and the deferring `CreateCalendarEvent` — on any
/// other host those registrations would return `PendingUserExecution`
/// forever while reading to the model as success. Second, whether the host
/// supports tool discovery and can render tool-call views. Channel bots keep
/// discovery, but only chat and agent-session transcripts render rich views.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiHost {
    /// The AI chat, and any host whose conversation is stored as a chat the
    /// frontend can render (scheduled agents, memory generation): composer
    /// cards finish deferred user tools there, after the turn.
    Chat,
    /// Macro's in-process agent serving an agent session: the same toolset
    /// as [`AiHost::Chat`], but its user tools are reviewed in the turn - the
    /// agent loop's finisher puts the call to the user over ACP and the tool
    /// returns the outcome - so the prompt describes a review card the agent
    /// waits on, never a pending composer. It presents views with the
    /// harness's `execution.views.present` instead of `DisplayResults`.
    AgentSession,
    /// The channel-mention bot: no composer, so `CreateCalendarEvent`
    /// executes directly in the agent loop and `SendEmail` is omitted. Replies
    /// contain text only, so this host also omits `DisplayResults`.
    ChannelBot,
    /// The MCP server: like [`AiHost::ChannelBot`] for user tools — MCP
    /// clients apply their own confirmation policy from tool annotations —
    /// and without the chat frontend's discovery/display tools.
    Mcp,
}

/// The tools whose schemas go out with every request on hosts with tool
/// search: the ones most turns use. Every other tool is deferred (see
/// [`DeferredToolSet`]), listed by name and summary in the prompt and loaded
/// with `LoadTools` when needed.
pub const EAGER_TOOLS: &[&str] = &[
    "BashCodeExecution",
    "ContentSearch",
    "CreateDocument",
    "DisplayResults",
    "DiscoverConnectors",
    "EditDocument",
    "GetThread",
    "ListEntities",
    "ListSkills",
    "LoadTools",
    "NameSearch",
    "ReadChannelMessageContext",
    "ReadAgentSession",
    "ReadChannelMessages",
    "ReadChannelThread",
    "ReadContent",
    "ReadMetadata",
    "ReadSkill",
    "SearchSkills",
    "SearchTools",
    "SelfKnowledge",
    "SendChannelMessage",
    "ShareWithChannel",
    "TextEditorCodeExecution",
    "WebFetch",
    "WebSearch",
];

/// The tools whose schemas go out with every request of an agent session
/// (the in-app chat AI's in-process engine): the small starter set an MCP
/// chat client is listed (`agent_egress::domain::direct_tools`), with the
/// session's own document edit tool and tool search. Every other tool is
/// deferred: named in the prompt, found with `SearchTools`, loaded with
/// `LoadTools`. Small on purpose: every first message pays for these, and a
/// model's long price tier (Haiku 5.5 at 100,000 tokens) caps the prompt.
pub const AGENT_SESSION_EAGER_TOOLS: &[&str] = &[
    "ContentSearch",
    "CreateDocument",
    "DescribeDatabase",
    "EditDocument",
    "ListEntities",
    "LoadTools",
    "NameSearch",
    "QueryDatabase",
    "ReadAgentSession",
    "ReadContent",
    "SearchTools",
    "SelfKnowledge",
];

/// Assemble the toolset and tool-use prompt for a host. These are actually
/// sent to the AI provider.
///
/// Tools whose provider this host has not configured are left out, so the
/// model is never offered them: `GenerateImage` is advertised only when
/// [`image_generation_configured`].
pub fn tools_for(host: AiHost) -> ToolSetWithPrompt {
    tools_for_inner(
        host,
        false,
        image_generation_configured(),
        anthropic_server_tools_configured(),
        code_projects_wired(),
        custom_connections_wired(),
        web_search_wired(),
        mcp_server_sharing_wired(),
        site_capture_wired(),
    )
}

/// Set once by the host that wires the code-projects service
/// (`CODE_PROJECTS_ENABLED`); never cleared.
static CODE_PROJECTS_WIRED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Tell the tool assembly that this process serves code projects. The host
/// calls it where it hands the service to the tool context, before it builds
/// any toolset; until then no host is offered the code-project tools.
pub fn mark_code_projects_wired() {
    CODE_PROJECTS_WIRED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether this process wired the code-projects service.
#[must_use]
pub fn code_projects_wired() -> bool {
    CODE_PROJECTS_WIRED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Set once by the host that serves workers (`WORKERS_ENABLED`), the only
/// callers of custom connections; never cleared.
static CUSTOM_CONNECTIONS_WIRED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Tell the tool assembly that this process serves workers, so starting a
/// custom connection leads somewhere. The host calls it before it builds
/// any toolset; until then no host is offered `CreateCustomConnection`.
pub fn mark_custom_connections_wired() {
    CUSTOM_CONNECTIONS_WIRED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether this process serves workers and so custom connections.
#[must_use]
pub fn custom_connections_wired() -> bool {
    CUSTOM_CONNECTIONS_WIRED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether this process lets the AI list and call the team's custom
/// connections (`CUSTOM_CONNECTIONS_FOR_ALL`): the host installed the calls
/// (`custom_connections::domain::ai_use::install`) only with that switch on
/// and workers served. Off, no host is offered `ListCustomConnections` or
/// `CallCustomConnection`.
#[must_use]
pub fn custom_connection_use_wired() -> bool {
    custom_connections::domain::ai_use::installed().is_some()
}

/// Whether this process offers web search (`WebSearch`, `WebFetch` and the
/// SDK's `macro.web`): decided once at startup from `TAVILY_API_KEY`
/// ([`web_search::configured`]). Without the key no host is offered the
/// tools, rather than tools whose every call fails.
#[must_use]
pub fn web_search_wired() -> bool {
    web_search::configured()
}

/// Whether this process can capture sites: both `BROWSER_RUN_*` settings
/// are present, as `build_site_capture_tool_context` decides. Without them
/// no host lists `CaptureSite`, `ReadSiteCapture`, `ComparePage` or
/// `ImportSite`, rather than tools whose every call refuses.
#[must_use]
pub fn site_capture_wired() -> bool {
    static CONFIGURED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        site_capture::outbound::browser_run::BrowserRunSettings::from_env().is_some()
    });
    *CONFIGURED
}

/// Whether this process offers the Prospecting tools: `TREG_API_KEY` is set.
/// Without it no host lists them.
#[must_use]
pub fn prospecting_wired() -> bool {
    treg_client::key_configured()
}

/// Set once by the host that wires custom MCP server sharing; never cleared.
static MCP_SERVER_SHARING_WIRED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Tell the tool assembly that this process serves custom MCP servers and
/// their shares. The host calls it before it builds any toolset; until
/// then no host is offered `ShareMcpServer` or `UnshareMcpServer`.
pub fn mark_mcp_server_sharing_wired() {
    MCP_SERVER_SHARING_WIRED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether this process serves custom MCP server sharing.
#[must_use]
pub fn mcp_server_sharing_wired() -> bool {
    MCP_SERVER_SHARING_WIRED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Every tool a host can have, whether or not this host configured its
/// provider. For schema generation, which must not depend on the
/// environment it runs in; never send this to a model.
pub fn tools_for_all_capabilities(host: AiHost) -> ToolSetWithPrompt {
    editing_mode::with_ai_editing_mode(editing_mode::AiEditingMode::Full, || {
        tools_for_inner(host, false, true, true, true, true, true, true, true)
    })
}

/// Direct tools retained when an agent can use the full Macro SDK through code.
/// Filtering happens before discovery and prompt construction, so lazy loading
/// cannot reintroduce the hidden SDK methods as direct tools.
pub fn tools_for_agent_code_mode() -> ToolSetWithPrompt {
    tools_for_inner(
        AiHost::AgentSession,
        true,
        image_generation_configured(),
        anthropic_server_tools_configured(),
        code_projects_wired(),
        custom_connections_wired(),
        web_search_wired(),
        mcp_server_sharing_wired(),
        site_capture_wired(),
    )
}

/// `toolset` with the tools that list and call the team's custom
/// connections when `on`, on the hosts that card a change first.
fn toolset_with_custom_connection_use(
    toolset: AsyncToolCollection<ToolServiceContext>,
    host: AiHost,
    on: bool,
) -> AsyncToolCollection<ToolServiceContext> {
    use custom_connections::inbound::toolset::{
        CustomConnectionUseToolContext, custom_connection_use_toolset,
    };
    match host {
        _ if !on => toolset,
        AiHost::AgentSession | AiHost::Mcp => toolset
            .add_subtoolset::<CustomConnectionUseToolContext>(custom_connection_use_toolset()),
        AiHost::Chat | AiHost::ChannelBot => toolset,
    }
}

/// The tool that needs an image provider.
const GENERATE_IMAGE: &str = "GenerateImage";

/// What the model reads in place of the `GenerateImage` guidance on a host
/// with no image provider.
const NO_IMAGE_GENERATION_NOTE: &str = "\n\nImage generation is not available here. If asked to make a picture, say so plainly; do not try to produce image bytes with other tools.\n";

/// `prompt` without the lines that tell the model to use `GenerateImage`,
/// and with a note that pictures cannot be made.
fn without_image_generation(prompt: &dyn std::fmt::Display) -> String {
    let rendered = prompt.to_string();
    let mut kept: String = rendered
        .split_inclusive('\n')
        .filter(|line| !line.contains(GENERATE_IMAGE))
        .collect();
    kept.push_str(NO_IMAGE_GENERATION_NOTE);
    kept
}

/// The per-use tools: code execution (`anthropic::toolset`) and web search and
/// fetch (`web_search`, Tavily). Their fees are charged per use, which a
/// token-only prepaid hold cannot cover, so the prepaid deployment never
/// offers them.
const ANTHROPIC_SERVER_TOOLS: &[&str] = &[
    "WebSearch",
    "WebFetch",
    "BashCodeExecution",
    "TextEditorCodeExecution",
];

/// The tools [`site_capture_wired`] gates. `ReadSiteStyle` is not one: it
/// reads a page without a browser.
const SITE_CAPTURE_TOOLS: &[&str] = &[
    "CaptureSite",
    "ReadSiteCapture",
    "ComparePage",
    "ImportSite",
];

/// The tools [`web_search_wired`] gates.
const WEB_SEARCH_TOOLS: &[&str] = &["WebSearch", "WebFetch"];

/// What the model reads in place of the web tools' guidance where this
/// deployment has no web search provider.
const NO_WEB_SEARCH_NOTE: &str = "\n\nWeb search is not available in this workspace yet: you cannot search the web or read web pages. If a request needs the web, say so plainly.\n";

/// What the model reads in place of the server tools' guidance where they
/// are unavailable.
const NO_SERVER_TOOLS_NOTE: &str = "\n\nWeb search, web fetch and code execution are not available here. If a request needs them, say so plainly.\n";

/// Whether this host may offer Anthropic's server tools: never when AI must be
/// prepaid, since their per-use fees have no hold.
#[must_use]
pub fn anthropic_server_tools_configured() -> bool {
    !ai_usage::config::requires_prepaid_financial_scope()
}

/// `prompt` without the lines that name a server tool, and with a note that
/// they are unavailable.
fn without_server_tools(prompt: &dyn std::fmt::Display) -> String {
    let rendered = prompt.to_string();
    let mut kept: String = rendered
        .split_inclusive('\n')
        .filter(|line| {
            !ANTHROPIC_SERVER_TOOLS
                .iter()
                .any(|name| line.contains(name))
        })
        .collect();
    kept.push_str(NO_SERVER_TOOLS_NOTE);
    kept
}

/// `text` without the lines that name any of `names`.
fn without_lines_naming(text: &str, names: &[&str]) -> String {
    text.split_inclusive('\n')
        .filter(|line| !names.iter().any(|name| line.contains(name)))
        .collect()
}

/// Existing agent-session tools exposed through the code-mode capability policy.
pub fn code_mode_tools() -> Arc<AiToolSet> {
    tools_for(AiHost::AgentSession).toolset
}

fn tools_for_inner(
    host: AiHost,
    code_mode_direct: bool,
    image_generation: bool,
    server_tools: bool,
    code_projects: bool,
    custom_connections: bool,
    web_search: bool,
    mcp_server_sharing: bool,
    site_capture: bool,
) -> ToolSetWithPrompt {
    let toolset = base_toolset()
        .add_subtoolset::<memory::ToolMemoryContext>(::memory::inbound::toolset::memory_toolset())
        .add_subtoolset::<ToolBookingManagementToolContext>(booking_management_toolset())
        .add_subtoolset::<ToolNotificationToolContext>(notification_toolset())
        .add_subtoolset::<ToolItemNotificationPreferenceToolContext>(
            item_notification_preference_toolset(),
        )
        .add_subtoolset::<ToolTeamCalendarToolContext>(team_calendar_toolset())
        .add_subtoolset::<RoutineToolContext>(routines::inbound::routine_toolset())
        // Team owners and admins set up their workspace from any host;
        // subagents do not manage the team.
        .add_subtoolset::<ToolTeamAdminToolContext>(team_admin_toolset())
        .add_subtoolset::<ToolCrmStageToolContext>(crm_stage_toolset());
    let toolset = match host {
        AiHost::Chat | AiHost::AgentSession => toolset
            .add_subtoolset::<ToolEmailToolContext>(email_toolset())
            .add_subtoolset::<ToolCalendarToolContext>(calendar_toolset())
            .add_subtoolset::<ToolBookingLinkToolContext>(booking_link_toolset())
            .add_tool::<forms::inbound::toolset::SetFormAccess, ToolFormsToolContext>(),
        AiHost::ChannelBot | AiHost::Mcp => toolset
            .add_subtoolset::<ToolEmailToolContext>(email_mcp_toolset())
            .add_subtoolset::<ToolCalendarToolContext>(calendar_mcp_toolset())
            .add_subtoolset::<ToolBookingLinkToolContext>(booking_link_mcp_toolset())
            .add_tool::<forms::inbound::toolset::SetFormAccess, ToolFormsToolContext>(),
    };
    // Every host sees and manages the caller's own connections; connecting
    // is a link the person finishes signed in, never a credential here.
    let toolset = toolset.add_subtoolset::<ToolConnectionToolContext>(
        pipedream_mcp::inbound::connections_toolset::connections_toolset(),
    );
    // Research lists, on every host, where the deployment has a treg key.
    let toolset = if prospecting_wired() {
        toolset.add_subtoolset::<prospecting::inbound::toolset::ProspectingToolContext>(
            prospecting::inbound::toolset::prospecting_toolset(),
        )
    } else {
        toolset
    };
    // Changes that grant team access (outside invites, making an admin,
    // auto-join on, removal) need a person's approval. An agent session asks
    // in the turn and applies only on approval; every other host gets a link
    // to team settings and changes nothing. Chat has no review card for
    // these, so it links too.
    let toolset = match host {
        AiHost::AgentSession => {
            toolset.add_subtoolset::<ToolTeamAdminToolContext>(team_access_review_toolset())
        }
        AiHost::Chat | AiHost::ChannelBot | AiHost::Mcp => {
            toolset.add_subtoolset::<ToolTeamAdminToolContext>(team_access_link_toolset())
        }
    };
    // Publishing an app puts it in front of people outside the workspace, so
    // it runs only on a person's approval: an agent session offers it as a
    // user tool, reviewed in the turn; the public MCP server as a plain tool
    // it holds itself (the session egress cards the workspace AI's call, an
    // API key's or agent's waits in the workspace), so the chat runner's
    // tool search finds it. Chat and channel bots leave it to the app bar.
    let toolset = match host {
        AiHost::AgentSession => toolset.add_subtoolset::<ToolPublishingToolContext>(
            app_publishing::inbound::toolset::publishing_review_toolset(),
        ),
        AiHost::Mcp => toolset.add_subtoolset::<ToolPublishingToolContext>(
            app_publishing::inbound::toolset::publishing_mcp_toolset(),
        ),
        AiHost::Chat | AiHost::ChannelBot => toolset,
    };
    // Workers record who started a run: the public MCP or a workspace agent.
    // Listing starts no run, so every host lists through the same context.
    let toolset = toolset.add_tool::<list_workers::ListWorkers, ToolWorkersToolContext>();
    let toolset = match host {
        AiHost::Mcp => toolset.add_subtoolset::<ToolMcpWorkersToolContext>(
            workspace_workers::inbound::toolset::workers_toolset(),
        ),
        AiHost::Chat | AiHost::AgentSession | AiHost::ChannelBot => toolset
            .add_subtoolset::<ToolWorkersToolContext>(
                workspace_workers::inbound::toolset::workers_toolset(),
            ),
    };
    // Starting a custom connection takes no login, only a link the person
    // finishes signed in; a channel bot does not set up the team's logins.
    // Only a process that serves workers offers it: elsewhere it would store
    // a connection nothing can use and answer a link to nothing.
    let toolset = match host {
        _ if !custom_connections => toolset,
        AiHost::Chat | AiHost::AgentSession | AiHost::Mcp => toolset
            .add_subtoolset::<ToolCustomConnectionsToolContext>(
            custom_connections::inbound::toolset::custom_connections_toolset(),
        ),
        AiHost::ChannelBot => toolset,
    };
    // Using the team's custom connections: only where every member may
    // (`custom_connection_use_wired`), and only on the hosts that card a
    // change before it runs (an agent session's tool gate, the public MCP
    // server's outward hold), as `PublishApp`.
    let toolset = toolset_with_custom_connection_use(
        toolset,
        host,
        custom_connections && custom_connection_use_wired(),
    );
    // Code projects ship behind a switch: with it off no host is offered the
    // tools at all, rather than tools that only answer "not turned on".
    let toolset = match (code_projects, host) {
        (false, _) => toolset,
        (true, AiHost::Mcp) => toolset.add_subtoolset::<ToolMcpCodeProjectsContext>(
            code_projects::inbound::toolset::project_toolset(),
        ),
        (true, AiHost::Chat | AiHost::AgentSession | AiHost::ChannelBot) => toolset
            .add_subtoolset::<ToolCodeProjectsContext>(
            code_projects::inbound::toolset::project_toolset(),
        ),
    };
    let toolset = toolset
        .add_subtoolset::<ToolImportToolContext>(import_toolset())
        .add_subtoolset::<ToolCodingAgentToolContext>(coding_agent_toolset());
    // Only Macro's own agents connect servers for the user, and only where
    // the call waits for the person's card (adding an outside system always
    // asks, `agent_egress` `always_asks`). Chat has no card, so it does not
    // offer it.
    let toolset = match host {
        AiHost::AgentSession => {
            toolset.add_subtoolset::<ToolMcpServerToolContext>(mcp_server_toolset::<
                mcp_client::outbound::NativeServerStore,
            >())
        }
        AiHost::Chat | AiHost::ChannelBot | AiHost::Mcp => toolset,
    };
    // The owner of a custom MCP server shares it with their team, from the
    // app's own AI or a connected agent. Offered only where this process
    // serves custom servers and their shares; a channel bot does not hand
    // out anyone's sign-in.
    let toolset = match host {
        _ if !mcp_server_sharing => toolset,
        // Sharing hands out the owner's sign-in, so it is made only on the
        // person's approval of the exact call: a user tool where the turn
        // reviews it, and a Settings link elsewhere.
        AiHost::AgentSession => toolset.add_subtoolset::<ToolMcpServerSharingToolContext>(
            mcp_client::inbound::toolset::sharing::mcp_server_sharing_review_toolset::<
                mcp_client::outbound::NativeServerStore,
            >(),
        ),
        AiHost::Chat | AiHost::Mcp => toolset.add_subtoolset::<ToolMcpServerSharingToolContext>(
            mcp_client::inbound::toolset::sharing::mcp_server_sharing_link_toolset::<
                mcp_client::outbound::NativeServerStore,
            >(),
        ),
        AiHost::ChannelBot => toolset,
    };
    let toolset = match host {
        AiHost::Chat | AiHost::AgentSession | AiHost::ChannelBot => toolset
            .add_tool::<SearchTools, ToolServiceContext>()
            .add_tool::<LoadTools, ToolServiceContext>(),
        AiHost::Mcp => toolset,
    };
    // Agent sessions present views with the harness's `execution.views.present`,
    // which checks a view before it is drawn and posts it with a DM reply.
    let toolset = match host {
        AiHost::Chat => toolset.add_tool::<DisplayResults, ToolServiceContext>(),
        AiHost::AgentSession | AiHost::ChannelBot | AiHost::Mcp => toolset,
    };
    // A direct upload needs a client that can PUT the bytes itself; in-app
    // hosts have no network-capable shell, so only MCP clients get it.
    let toolset = match host {
        AiHost::Mcp => toolset.add_tool::<
            channels::inbound::toolset::CreateChannelMediaUpload,
            ToolChannelMediaUploadToolContext,
        >(),
        AiHost::Chat | AiHost::AgentSession | AiHost::ChannelBot => toolset,
    };
    // Connector discovery belongs to agent sessions. Their runtime refreshes
    // the permitted connector list before the next turn after authorization.
    let toolset = match host {
        AiHost::AgentSession => toolset.add_tool::<
            pipedream_mcp::inbound::toolset::DiscoverConnectors,
            ToolConnectorToolContext,
        >(),
        AiHost::Chat | AiHost::ChannelBot | AiHost::Mcp => toolset,
    };
    let mut toolset = toolset;
    if !image_generation {
        // Without a provider every call would fail; keep the model from
        // offering pictures it cannot make.
        toolset.tools.retain(|name, _| name != GENERATE_IMAGE);
    }
    if !server_tools {
        toolset
            .tools
            .retain(|name, _| !ANTHROPIC_SERVER_TOOLS.contains(&name.as_str()));
    }
    if !site_capture {
        // Without a browser every call answers that capturing is off; the
        // tools that name them say to use ReadSiteStyle instead.
        toolset
            .tools
            .retain(|name, _| !SITE_CAPTURE_TOOLS.contains(&name.as_str()));
    }
    if !web_search {
        // Without a provider key every call would fail.
        toolset
            .tools
            .retain(|name, _| !WEB_SEARCH_TOOLS.contains(&name.as_str()));
    }
    if code_mode_direct {
        // Review submission still needs these user-tool implementations internally,
        // but advertising their blocking agent calls would reintroduce elicitation.
        toolset.tools.retain(|name, _| {
            !matches!(name.as_str(), "SendEmail" | "CreateCalendarEvent")
                && !agent_code_mode::domain::covered_by_code_sdk(
                    name,
                    toolset.user_tools.contains_key(name),
                )
        });
    }
    // Offer only the editing-worker tools this deployment runs
    // (`editing_mode`); what is left names none that was taken out.
    let editing = editing_mode::ai_editing_mode();
    editing_mode::retain_offered(&mut toolset, editing);
    // External MCP clients have no `LoadTools`, so they get every schema.
    let deferred = match host {
        AiHost::AgentSession if !code_mode_direct => deferred_tools(
            &toolset,
            &editing_mode::eager_tools_from(editing, AGENT_SESSION_EAGER_TOOLS),
        ),
        AiHost::Chat | AiHost::AgentSession | AiHost::ChannelBot => {
            deferred_tools(&toolset, &editing_mode::eager_tools(editing))
        }
        AiHost::Mcp => Arc::from([]),
    };
    // Chat cuts long tool results for the model (`agent::ToolResultLimit`)
    // and pages through them with this tool, over the context's
    // `tool_results`. Added after deferral so its schema always goes out:
    // the note on a cut result tells the model to call it directly. Agent
    // sessions add their own over a turn context.
    let toolset = match host {
        AiHost::Chat => toolset.add_tool::<agent::ReadToolResult, agent::ToolResultLimit>(),
        AiHost::AgentSession | AiHost::ChannelBot | AiHost::Mcp => toolset,
    };
    use agent_code_mode::domain::{GuideHost, inline_guides};
    // Code mode starts agent sessions through the SDK, whose guidance says
    // how; direct hosts keep the dispatch tools' own guidance.
    let (tools_prompt, guides): (String, &str) = match host {
        AiHost::Chat => (
            prompt::TOOL_USE_PROMPT
                .compose(&prompt::coding_agents::PROMPT)
                .to_string(),
            inline_guides(GuideHost::Direct),
        ),
        AiHost::AgentSession if code_mode_direct => (
            prompt::CODE_MODE_SESSION_TOOL_USE_PROMPT.to_string(),
            inline_guides(GuideHost::Code),
        ),
        AiHost::AgentSession => (
            prompt::SESSION_TOOL_USE_PROMPT
                .compose(&prompt::coding_agents::PROMPT)
                .to_string(),
            inline_guides(GuideHost::Direct),
        ),
        AiHost::ChannelBot | AiHost::Mcp => (
            prompt::DIRECT_TOOL_USE_PROMPT
                .compose(&prompt::coding_agents::PROMPT)
                .to_string(),
            inline_guides(GuideHost::Direct),
        ),
    };
    // Direct-tool hosts call the domain tools themselves, so they get how a
    // page goes live on the business's own subdomain.
    let with_domains;
    // MCP clients get it in the server instructions instead.
    let guides: &str = if (matches!(host, AiHost::AgentSession) && code_mode_direct)
        || matches!(host, AiHost::Mcp)
    {
        guides
    } else {
        with_domains = format!(
            "{guides}\n# Macro domains\n{}\n",
            customer_domains::inbound::toolset::DOMAINS_NOTE
        );
        &with_domains
    };
    // The tool rules get the "not available here" note; the SDK guidance
    // only loses the lines that name a tool this host does not offer.
    let (tools_prompt, guides) = if image_generation {
        (tools_prompt, guides.to_owned())
    } else {
        (
            without_image_generation(&tools_prompt),
            without_lines_naming(guides, &[GENERATE_IMAGE]),
        )
    };
    let (tools_prompt, guides) = if server_tools {
        (tools_prompt, guides)
    } else {
        (
            without_server_tools(&tools_prompt),
            without_lines_naming(&guides, ANTHROPIC_SERVER_TOOLS),
        )
    };
    // The server-tools note already says web search is unavailable.
    let (tools_prompt, guides) = if web_search || !server_tools {
        (tools_prompt, guides)
    } else {
        let mut kept = without_lines_naming(&tools_prompt, WEB_SEARCH_TOOLS);
        kept.push_str(NO_WEB_SEARCH_NOTE);
        (kept, without_lines_naming(&guides, WEB_SEARCH_TOOLS))
    };
    // Guidance for tools this deployment does not offer goes too
    // (`editing_mode`): the tool rules get the note on what to use instead,
    // the SDK guidance only loses or rewords the lines that name such a tool.
    let (tools_prompt, guides) = (
        editing_mode::guidance_for(editing, &tools_prompt),
        editing_mode::guides_for(editing, &guides),
    );
    // The content scheduler's tools are behind a per-person flag: they stay
    // searchable for people who have it (`ai_toolset::hidden` drops them for
    // the rest), but the shared prompt never names them.
    let catalog: Vec<(&str, &str)> = deferred
        .iter()
        .filter(|tool| !content_scheduler::domain::gate::TOOLS.contains(&tool.name.as_str()))
        .map(|tool| (tool.name.as_str(), tool.description.as_str()))
        .collect();
    let deferred_section = prompt::deferred_tools::render(&catalog).unwrap_or_default();
    let prompt = format!("{tools_prompt}{guides}{deferred_section}");
    // Only code-mode sessions route SDK entities per turn.
    let routed_prompt = if code_mode_direct {
        format!("{tools_prompt}{deferred_section}")
    } else {
        prompt.clone()
    };
    ToolSetWithPrompt {
        toolset: Arc::new(toolset),
        prompt: Box::new(prompt),
        routed_prompt: Box::new(routed_prompt),
        deferred,
    }
}

/// Tools the web app has no card of its own for, by name. They are left out
/// of the frontend typegen, so the web app shows a call through its generic
/// tool card and words a held call by the tool's name. The model is still
/// offered every one of them: this list only shapes the generated TypeScript.
///
/// Adding a card and approval wording for one in `apps/web` is what takes it
/// off this list. Never match by pattern here: name each tool.
pub const WEB_GENERIC_CARD_TOOLS: &[&str] = &[
    // Code projects: files, drafts and history of a worker's repository.
    "CreateCodeProject",
    "CreateDraft",
    "DiffProject",
    "DropDraft",
    "ListCodeProjects",
    "ListFiles",
    "MergeDraft",
    "ProjectHistory",
    "ReadFiles",
    "RestoreProject",
    "WriteFiles",
    // Team membership and settings. Each change is confirmed by a person.
    "InviteOutsideTeamMember",
    "InviteTeamMember",
    "MakeTeamAdmin",
    "RemoveMember",
    "SetMemberRole",
    "TurnOnDomainAutoJoin",
    "UpdateTeamSettings",
    // Custom connections.
    "CallCustomConnection",
    "CreateCustomConnection",
    "ListCustomConnections",
    // Deleting and replacing workspace items.
    "DeleteChannel",
    "DeleteDashboard",
    "ReplaceDocumentContent",
    // CRM stage defaults.
    "SetCrmDefaultStages",
    // One-time CRM data moves, each run first as a dry run.
    "ConvertPipelineToContacts",
    "CopyPipelineFieldsToContacts",
    // CRM items an unattended app left for a person to decide.
    "ListCrmReviews",
    "ResolveCrmReview",
    // Publishing apps for outside visitors. Publishing is confirmed by a person.
    "PublishApp",
    "ReadPublication",
    "UnpublishApp",
    // A business's own hostnames.
    "ConnectDomain",
    "DomainStatus",
    "ListDomains",
    "RemoveDomain",
    "SetPrimaryDomain",
    // Using an app the way its buttons do.
    "ListAppActions",
    "RunAppAction",
    // Testing an app, removing the rows a test added, restoring a version.
    "RemoveAppTestRows",
    "RestoreApp",
    "TestApp",
    // Where a domain's DNS is managed, its records at the person's DNS
    // provider, and a live site's look.
    "AddDomainRecords",
    "FindDnsProvider",
    "ReadSiteStyle",
    // Capturing the person's own site, reading a capture, comparing a
    // rebuild with it, importing it.
    "CaptureSite",
    "ComparePage",
    "ImportSite",
    "ReadSiteCapture",
    // The Content app's scheduled social posts; nothing here sends, so a held
    // call needs no wording of its own.
    "CancelScheduledPost",
    "CreateScheduledPost",
    "EditScheduledPost",
    "ListScheduledPosts",
    "ListSocialAccounts",
    "RetryScheduledPost",
];

/// A schema source without the [`WEB_GENERIC_CARD_TOOLS`].
struct WithWebCards<'a>(&'a dyn ToolSchemaGenerator);

impl ToolSchemaGenerator for WithWebCards<'_> {
    fn register_schemas(
        &self,
        generator: &mut schemars::SchemaGenerator,
    ) -> Vec<ai_toolset::schema::FrontendToolEntry> {
        self.0
            .register_schemas(generator)
            .into_iter()
            .filter(|entry| !WEB_GENERIC_CARD_TOOLS.contains(&entry.name.as_str()))
            .collect()
    }
}

/// Frontend typegen schemas with shared, deduplicated `$defs`.
///
/// These feed `gen_tool_schemas` / `generate-dcs-tools.ts` and are never
/// sent to AI providers.
pub fn all_tool_frontend_schemas() -> FrontendSchemas {
    frontend_schemas_builder()
        .merge(&WithWebCards(&tools_for_all_capabilities(
            AiHost::AgentSession,
        )))
        .merge(&agent_code_mode::inbound::toolset::toolset())
        // Persisted legacy calls still render, but are never executable or advertised.
        .merge(&chat::inbound::toolset::chat_toolset::<
            ToolChatService,
            ToolEntityAccessService,
        >())
        .merge(&read::read_thread())
        // Chat's own paging tool; agent sessions add theirs outside this crate.
        .merge(
            &AsyncToolCollection::<agent::ToolResultLimit>::new()
                .add_tool::<agent::ReadToolResult, agent::ToolResultLimit>(),
        )
        .merge(&schemas::subagent::subagent())
        .merge(&schemas::read_activity::read_activity())
        .merge(&frontend_compat::LegacyConversationSchemas)
        .build()
}

pub fn no_tools() -> ToolSetWithPrompt {
    ToolSetWithPrompt {
        prompt: Box::new(&prompt::BASE_PROMPT),
        routed_prompt: Box::new(&prompt::BASE_PROMPT),
        toolset: Arc::new(AsyncToolCollection::new()),
        deferred: Arc::from([]),
    }
}
