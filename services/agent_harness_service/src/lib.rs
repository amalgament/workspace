#![recursion_limit = "256"]
//! The agent harness service: its HTTP features and its composition root.
//!
//!
//! The hexagon lives in `crates/agent_harness`; this binary is the shell
//! around it: it builds the Postgres repositories, the container
//! manager (Daytona, or local Docker when opted in), and a channel service with the full side-effect stack for
//! announcements, derives agent triggers from `macro.channels`, then drives
//! the orchestrator from the resulting `macro.agent_sessions` events.
//!
//! The service lives in this library, and `main.rs` only starts it, so the
//! crate compiles once and its build is shareable through the compiler cache
//! (a binary's own modules are neither).

// Modules shared with the OpenAPI binaries name this crate by its own name.
extern crate self as agent_harness_service;

pub mod cognition;
pub mod confirmed_approvals;
pub mod outward_holds;
pub mod contact_gate;
pub mod product_analytics;
pub mod project_workers;
pub mod server_analytics;

mod agent_git;
mod agent_runtime_directory;
mod anthropic_gateway;
mod api;
mod bots_directory;
mod code_mode;
mod code_project_sources;
mod coding_agent;
mod coding_agents;
mod computers;
mod config;
mod containers;
mod content_posts;
mod conversation_admission;
mod email_bounces;
mod external_session_requests;
mod harness_bindings;
mod internal_mcp;
mod mcp_result;
mod model_catalog;
mod model_providers;
/// The in-process agent's chats on opencode runners (`ai-runtime` flag).
mod opencode_runtime;
mod outside_actions;
mod permission_policy;
mod preview;
mod public_mcp;
mod pull_request_archive;
mod routine_code;
mod routine_sessions;
mod runtime_commands;
mod runtime_gauges;
mod sandbox_billing;
mod sandbox_model_proxy;
mod workspace_archives;
mod sandbox_provider;
mod scheduling;
mod speech_gateway;
mod system_one;
mod trigger;
mod voice_gateway;
mod workers;

#[cfg(test)]
mod test;
#[cfg(test)]
mod test_funding;

// Amalgament: defined in `api` so every target compiling that module has them.
pub(crate) use api::{egress_model_gateways, unless_prepaid};
use std::{future::Future, pin::Pin, sync::Arc};

use agent_changes::domain::pull_request::PullRequestChanges;
use agent_changes::domain::service::{AgentChangesService, CaptureOnTurnEnd};
use agent_changes::inbound::axum_router::AgentChangesRouterState;
use agent_changes::outbound::postgres::PgChangesetRepo;
use agent_changes::outbound::s3::S3ChangesetBlobStore;
use agent_egress::domain::approval::ToolApprovalService;
use agent_egress::domain::service::EgressServiceImpl;
use agent_egress::outbound::custom_mcp::WithCustomMcp;
use agent_egress::outbound::forwarder::ReqwestForwarder;
use agent_egress::outbound::github_tokens::GithubAppTokens;
use agent_egress::outbound::macro_mcp::{MacroApiTokenSigner, WithMacroMcp};
use agent_egress::outbound::mcp_credentials::PipedreamMcpCredentials;
use agent_egress::outbound::session_authority::StoredTokenSessionAuthority;
use agent_egress::outbound::tool_approvals::{PgToolApprovalSignals, PgToolApprovalStore};
use agent_fold::domain::service::FoldedMessageService;
use agent_harness::domain::model::{
    AgentKind, AgentRuntimeConfig, HarnessCommand, HarnessDefaults, SessionDefaults,
    SessionRepository, StaticFileLinks,
};
use agent_harness::domain::model_load::AgentModelsServiceImpl;
use agent_harness::domain::ports::AgentRuntimeDirectory as _;
use agent_harness::domain::ports::LateBoundHeldToolCallObserver;
use agent_harness::domain::service::AgentHarnessService;
use agent_harness::domain::trigger_router::{
    RoutedTrigger, agent_trigger_bot_id, route_agent_trigger,
};
use agent_harness::inbound::model_load::AgentModelsRouterState;
use agent_harness::inbound::repositories::AgentRepositoriesRouterState;
use agent_harness::inbound::runtime_gateway::RuntimeGatewayState;
use agent_harness::inbound::tool_approvals::{ToolApprovalsRouterState, tool_approvals_router};
use agent_harness::outbound::agent_prompt_composer::LexicalAgentPromptComposer;
use agent_harness::outbound::channel_announcer::MessageAnnouncer;
use agent_harness::outbound::channel_prompt_context::MessagePromptContextAdapter;
use agent_harness::outbound::containers::HarnessContainers;
use agent_harness::outbound::cursor::{CursorContainerManager, PgCursorApiKeys, PostgresJournal};
use agent_harness::outbound::daytona::{
    AnthropicApiKey as AnthropicApiKeySecret, DaytonaApiKey as DaytonaApiKeySecret,
    DaytonaContainerManager, DaytonaSettings, Snapshot,
};
use agent_harness::outbound::egress::EgressProvisioner;
use agent_harness::outbound::forward::RedisCommandForwarder;
use agent_harness::outbound::github_branches::GithubRepositoryBranches;
use agent_harness::outbound::github_repositories::GithubReachableRepositories;
use agent_harness::outbound::local::{LocalContainerManager, LocalSettings};
use agent_harness::outbound::notifications::IngressAgentSessionNotifier;
use agent_harness::outbound::primary_calendar_time_zones::PrimaryCalendarTimeZones;
use agent_harness::outbound::prompt_mentions::{LexicalPromptMentions, PgSessionAccess};
use agent_harness::outbound::routing::RoutedContainerManager;
use agent_harness::outbound::runtime_registry::{HarnessKeyedConnections, RuntimeRegistry};
use agent_harness::outbound::tool_approvals::{
    ReleaseHeldCallsOnTurnEnd, SessionToolApprovalAnnouncer,
};
use agent_inmem::domain::engine::TurnEngine;
use agent_inmem::outbound::acp_mcp::AcpMcpConnector;
use agent_inmem::outbound::egress_mcp::EgressMcpClient;
use agent_inmem::outbound::local_attachments::StaticFileAttachmentTurnEngine;
use agent_inmem::outbound::log_frames::LogFrameSource;
use agent_inmem::outbound::manager::InMemAgentManager;
use agent_inmem::outbound::tool_catalog::McpToolCatalog;
use agent_inmem::rig_engine::RigTurnEngine;
use agent_runtime_directory::PgAgentRuntimeDirectory;
use agent_session::domain::model::{AgentMcpServers, ReplicaId};
use agent_session::domain::ports::{NoOpRealtime, SessionOwnership as _};
use agent_session::domain::service::{AgentSessionService, AgentSessionServiceImpl};
use agent_session::domain::work_registration::{WorkRegistrationRealtime, WorkRegistrationService};
use agent_session::inbound::axum_router::{
    AgentSessionControlState, AgentSessionRouterState, CreateSessionState,
};
use agent_session::outbound::broker_lifecycle_publisher::BrokerLifecyclePublisher;
use agent_session::outbound::connection_gateway_realtime::ConnectionGatewayAgentSessionRealtime;
use agent_session::outbound::name_generator::HaikuAgentSessionNameGenerator;
use agent_session::outbound::postgres::PgAgentSessionRepo;
use agent_session_realtime::outbound::redis_stream::publisher::RedisLogStreamRealtime;
use agent_trigger::domain::broker_events::AgentSessionMacroEvent;
use anyhow::Context as _;
use bot_id::BotId;
use bots::outbound::pg_bots_repo::PgBotsRepo;
use bots_directory::PgBotDirectory;
use channels::domain::side_effects::{ChannelSideEffectService, SpawnedChannelEventDispatcher};
use channels::outbound::connection_gateway_realtime::ConnectionGatewayChannelRealtimePublisher;
use channels::outbound::contacts_dispatcher::ContactsChannelDispatcher;
use channels::outbound::notification_sender::NotificationChannelSender;
use channels::outbound::pg_channels_repo::PgChannelsRepo;
use channels::outbound::pg_side_effect_context::PgChannelSideEffectContext;
use coding_agent::PgCodingAgentSource;
use config::{Config, Environment};
use connection_gateway_client::ConnectionGatewayClient;
use containers::{InMemRuntime, RoutedContainers};
use cursor_api_key::cipher::{AwsKmsCiphertexts, KmsCursorApiKeyCipher};
use cursor_cloud_agents::api::cursor_api_base_url;
use entity_registry::OwnerGrantPolicy;
use entity_registry_db_utils::OwnedEntityRegistrar;
use github::domain::service::{
    InstallationTokenConfig, InstallationTokenService, ReachableRepositoriesService,
};
use github::outbound::github_sync_client::GithubSyncClientImpl;
use github::outbound::pg_github_sync_repo::PgGithubSyncRepo;
use github::outbound::pull_request_diff::GithubPullRequestDiffClient;
use github_pull_requests::domain::service::GithubPullRequestChangesetStore;
use github_pull_requests::outbound::pg_github_pull_request_repo::PgGithubPullRequestRepo;
use github_pull_requests::outbound::s3_patch_store::S3GithubPullRequestPatchStore;
use harness_bindings::{PgHarnessBindings, PgHarnessPresence, RUNTIME_CONNECTION_RENEW_EVERY};
use harnesses::outbound::pg_harness_repo::PgHarnessRepo;
use kafka_util::{GroupName, KafkaEventConsumer, consumer_span, record_span_error};
use lexical_client::LexicalClient;
use macro_auth::middleware::decode_jwt::JwtValidationArgs;
use macro_authorization::{
    InternalAuthConfig, MacroAuthJwtValidator, MacroAuthorizationServiceImpl,
    MacroAuthorizationState, PgBotAuthorizationRepo, PgBotAuthorizer, PgHarnessAuthorizationRepo,
    PgHarnessAuthorizer, PgUserApiKeyAuthorizationRepo, PgUserApiKeyAuthorizer,
};
use macro_entrypoint::shutdown_signal;
use macro_event_broker::{
    KafkaConsumerAdapter, KafkaEventPublisher, MacroEvent as _, MacroEventBrokerService,
    MacroEventCollection as _, MacroEventConsumerService,
};
use macro_service_urls::{
    AgentHarnessEgressUrl, ConnectionGatewayUrl, LexicalServiceUrl, McpServiceUrl,
    StaticFilePublicUrl, StaticFileServiceUrl,
};
use mcp_client::domain::models::AesKey;
use mcp_client::outbound::NativeServerStore;
use mcp_client::outbound::pg_server_repo::PgServerRepo;
use model_providers::{
    CursorModels, InMemoryModels, MacrodModels, PgKnownModels, VisibleHarnessAccess,
};
use permission_policy::PgPermissionPolicySource;
use pipedream_mcp::outbound::api::{PipedreamClient, PipedreamConfig};
use pipedream_mcp::outbound::composio::ComposioConfig;
use pipedream_mcp::outbound::pg_connection_repo::PgConnectionRepo;
use pipedream_mcp::outbound::provider::{ConnectionsClient, ConnectionsProvider};
use rdkafka::consumer::CommitMode;
use rdkafka::message::{BorrowedMessage, Message as _};
use sqlx::postgres::PgPoolOptions;
use tokio_retry::{Retry, strategy::FixedInterval};
use tracing::Instrument as _;

use agent_session::domain::ports::{NoOpAgentSessionNameGenerator, NoOpTurnObserver};
use runtime_commands::consume_runtime_commands;

/// Consumer group owning this harness's agent-session offsets.
///
/// TODO: one group per bot deployment. Two bots sharing this name would
/// split partitions between them and each miss half its events; fine while
/// exactly one harness deployment exists.
struct AgentHarnessConsumerGroup;

const RUNTIME_COMMAND_CONSUMER_ATTEMPTS: usize = 5;
/// Routine code programs the harness runs at once. Steps beyond it wait for a
/// slot before their credential is minted, so they never queue in the executor.
const ROUTINE_CODE_SLOTS: usize = 4;
/// Calls of one SDK operation a routine code step may make; sessions get 200.
const ROUTINE_CALLS_PER_OPERATION: u32 = 1000;

impl GroupName for AgentHarnessConsumerGroup {
    const GROUP_NAME: &'static str = "agent-harness-service";
}

macro_event_broker::declare_topics!(DeclaredMacroEvent: AgentSessionMacroEvent);

type HarnessKafkaAdapter = KafkaConsumerAdapter<AgentHarnessConsumerGroup, DeclaredMacroEvent>;
type HarnessConsumer = MacroEventConsumerService<DeclaredMacroEvent, HarnessKafkaAdapter>;

fn commit_message(consumer: &HarnessConsumer, message: &BorrowedMessage<'_>) -> anyhow::Result<()> {
    consumer
        .inner()
        .commit_message(message, CommitMode::Sync)
        .map_err(|error| anyhow::anyhow!("failed to commit agent session offset: {error:?}"))
}

type HarnessWork =
    Pin<Box<dyn Future<Output = agent_harness::domain::error::Result<()>> + Send + 'static>>;

struct PendingHarnessWork {
    session_id: agent_session::domain::model::AgentSessionId,
    span: tracing::Span,
    work: HarnessWork,
    description: &'static str,
}

const DEFAULT_POSTHOG_HOST: &str = "https://us.i.posthog.com";

/// Whether the macro MCP upstream may be plain http.
fn mcp_upstream_allows_http(environment: &Environment, allow_http: Option<&str>) -> bool {
    matches!(environment, Environment::Local)
        || matches!(
            allow_http.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
            Some("on" | "true" | "1")
        )
}

fn macro_mcp_endpoint(base_url: &McpServiceUrl) -> Result<url::Url, url::ParseError> {
    // Append rather than Url::join("/mcp"), which would discard the gateway prefix.
    url::Url::parse(&format!("{}/mcp", base_url.trim_end_matches('/')))
}

// Share the exact authenticated internal router between the listener and the
// in-process MCP transport; internal tools are not third-party egress apps.
fn internal_mcp_handler(
    app: axum::Router,
) -> agent_inmem::outbound::egress_mcp::InternalMcpHandler {
    use http_body_util::BodyExt as _;
    use tower::ServiceExt as _;
    Arc::new(move |request| {
        let app = app.clone();
        Box::pin(async move {
            let response = match app.oneshot(request.map(axum::body::Body::new)).await {
                Ok(response) => response,
                Err(never) => match never {},
            };
            response.map(|body| {
                body.map_err(|error| -> agent_egress::domain::model::BoxError { Box::new(error) })
                    .boxed_unsync()
            })
        })
    })
}

pub async fn run() -> anyhow::Result<()> {
    agent_harness::install_tls_provider();
    // Which editing-worker tools every toolset below offers (AI_EDITING_MODE:
    // off, mechanical or full). Read first, so a misspelt value stops the
    // process before it serves anything.
    let ai_editing = ai_tools::editing_mode::init_ai_editing_mode_from_env()?;
    tracing::info!(mode = ai_editing.as_str(), "AI editing mode");
    // AWS first, because the config's secrets resolve through Secrets Manager.
    let aws_config = macro_aws_config::get_macro_aws_config().await;
    let secrets = secretsmanager_client::SecretsManager::new(aws_sdk_secretsmanager::Client::new(
        &aws_config,
    ));
    let config = Config::from_env()?
        .resolve_remote_secrets(Environment::new_or_prod(), &secrets)
        .await
        .context("failed to resolve agent harness service secrets")?;
    let computer_fleet = config.computer_fleet()?;
    let non_user_owners = config.non_user_owners()?;
    let bot_id = BotId::new_from_uuid(config.harness_bot_id);
    let enable_dev_commands = matches!(
        config.environment,
        Environment::Local | Environment::Develop
    );
    // Unselected sessions use the in-process bot in every environment.
    // Explicit coding-agent selections still use their configured runtimes.
    let inmem_bot = bot_id::MACRO_NEW_BOT_ID;

    let pool = PgPoolOptions::new()
        .min_connections(1)
        .max_connections(config.database_max_connections)
        .connect(config.database_url.as_ref())
        .await
        .context("failed to connect to macrodb")?;

    // AI runs only priced: load every price before serving, refuse to start
    // without them, and keep them fresh. Gateway calls also run only on
    // routes the model catalog allows, refreshed daily.
    let pricing_cancel = tokio_util::sync::CancellationToken::new();
    let pricing_tasks = tokio_util::task::TaskTracker::new();
    ai_usage::load_prices(&pool)
        .await
        .context("failed to load AI prices")?;
    pricing_tasks.spawn(ai_usage::run_price_refresh(
        pool.clone(),
        pricing_cancel.clone(),
    ));
    model_catalog::start(&pool, &pricing_tasks, pricing_cancel.clone())
        .context("failed to start the model catalog")?;

    // One PostHog capture for every server event this process sends: a
    // `$ai_generation` per model attempt, MCP traffic and ERROR-level
    // failures. Off unless POSTHOG_CAPTURE_API_KEY is set.
    let analytics_cancel = tokio_util::sync::CancellationToken::new();
    let analytics_tasks = tokio_util::task::TaskTracker::new();
    let server_analytics = server_analytics::ServerAnalytics::from_env(
        config.environment,
        pool.clone(),
        &analytics_tasks,
        analytics_cancel.clone(),
    );
    server_analytics::generations::install(&server_analytics);
    server_analytics::turns::install(&server_analytics);
    server_analytics::exceptions::install(&server_analytics);

    // Built before the sessions rather than beside the other channel plumbing
    // below: this service owns the live actors, so it is where a session's
    // frames are streamed from.
    let connection_gateway = Arc::new(ConnectionGatewayClient::new(
        config.internal_api_key.clone(),
        ConnectionGatewayUrl::new()?.to_string(),
    ));

    // Sessions: persistence and live actors. The same repo answers every port,
    // as in the `document_storage_service` root - a session's actor writes its
    // log and pushes each frame at the channel's participants so a viewer sees
    // it happen.
    let session_registrar =
        OwnedEntityRegistrar::new(OwnerGrantPolicy::new(PgBotsRepo::new(pool.clone())));
    let session_list_policy = agent_session::domain::list_visibility::SessionListPolicy {
        hide_agent_dms: config.hide_agent_dm_sessions,
    };
    let session_repo = PgAgentSessionRepo::new(pool.clone(), session_registrar.clone())
        .with_list_policy(session_list_policy);
    session_list_policy.reconcile(&session_repo).await?;
    let entity_access = Arc::new(
        entity_access::domain::service::EntityAccessServiceImpl::new(
            entity_access::outbound::PgAccessRepository::new(pool.clone()),
        ),
    );
    // Frames reach the owner plus whoever currently holds session access,
    // which for a document-born session follows the document's own grants.
    let session_audience = agent_session::domain::audience::AuthorizedSessionAudience::new(
        session_repo.clone(),
        (*entity_access).clone(),
        agent_session::outbound::connection_gateway_realtime::ConnectionGatewaySessionSubscriptions(
            connection_gateway.clone(),
        ),
    );
    // One ownership identity for the whole process. Both attach-capable
    // service instances below live here, so they share it.
    let replica = ReplicaId::mint();
    tracing::info!(%replica, "harness replica identity");
    // Bound to the harness once it exists (it is built *from* this service);
    // both attach-capable service instances report turns to the same one.
    let turn_observer = Arc::new(agent_session::domain::ports::LateBoundTurnObserver::new());
    // One broker for channel side effects and session lifecycle facts alike;
    // every session service instance publishes lifecycle through the same
    // adapter, so a rename from any of them lands on the topic.
    let broker = MacroEventBrokerService::new(
        KafkaEventPublisher::new(config.kafka_brokers.as_ref())
            .context("failed to create kafka event publisher")?,
        macro_event_broker::GlobalSpawner,
    );
    // Registered work viewers hear session changes as Soup patches, which the GraphQL process
    // already streams to each of them. Signals run off the publishing task.
    let work_registration_signal =
        soup_realtime::outbound::agent_sessions::SoupWorkRegistrationSignal(Arc::new(
            soup_realtime::domain::service::SoupRealtimeServiceImpl::new(
                soup_realtime::outbound::entity_access::EntityAccessExpander::new(
                    (*entity_access).clone(),
                ),
                soup_realtime::outbound::kafka_publisher::KafkaSoupRealtimePublisher::new(
                    broker.clone(),
                ),
            ),
        ));
    let work_registration_tasks = tokio_util::task::TaskTracker::new();
    let notifications = Arc::new(notification::domain::service::SqsNotificationIngress {
        queue: notification::outbound::queue::SqsQueue::new(
            aws_sdk_sqs::Client::new(&aws_config),
            macro_queues::NotificationIngressQueue::new().to_string(),
        ),
    });
    // A user linked to a platform organization is admitted by its platform
    // credits, asked through the authentication service.
    let admission = ai_billing::composition::pg_admission_service(
        pool.clone(),
        config.enable_ai_usage_enforcement,
        config.ai_pricing(),
        config.auth_service_client()?,
    );
    // One recorder for everything this process meters: in-memory agent
    // turns, session naming, trigger inference, and repository selection.
    // Counted usage asks the authentication service (which owns Stripe) to
    // settle the payer, the same way document cognition does, so credits are
    // consumed and a reload follows an agent turn rather than the next
    // Billing page view.
    let recorder = ai_billing::composition::pg_settling_recorder(
        pool.clone(),
        config.enable_ai_usage_enforcement,
        config.ai_pricing(),
        config.settlement_route()?,
    );
    let input_service = Arc::new(
        universal_input::domain::UniversalInputService::new(
            system_one::classifier(recorder.clone())?,
            universal_input::domain::temporal::WithTemporalExtraction::new(
                universal_input::domain::search::WithSearchExtraction::new(
                    universal_input::domain::FallbackFieldExtractor::new(
                        universal_input::outbound::clairic::ClairicFieldExtractor::from_config(
                            &config.cloudflare_account_id,
                            &config.cloudflare_api_token,
                            recorder.clone(),
                            ai_usage::config::requires_prepaid_financial_scope(),
                        )?,
                        universal_input::outbound::AgentFieldExtractor::new(recorder.clone()),
                    ),
                ),
                universal_input::outbound::temporal::AgentTemporalExtractor::new(recorder.clone()),
            ),
            admission.clone(),
        )
        // Under prepaid AI none of these models can hold credits, so the routes
        // say suggestions are not offered instead of failing each request.
        .with_prepaid(ai_usage::config::requires_prepaid_financial_scope()),
    );
    let thread_due_dates = Arc::new(
        universal_input::domain::temporal::thread_due_date::ThreadDueDateService::new(
            universal_input::outbound::thread_due_date::AgentThreadFactExtractor::new(
                recorder.clone(),
            ),
            admission.clone(),
        ),
    );
    let lifecycle_publisher = Arc::new(BrokerLifecyclePublisher::new(broker.clone()));
    // Shared with every replica: runtime command forwarding, model probes,
    // and the agent session log stream.
    let redis = redis::Client::open(config.redis_uri.as_ref())
        .context("failed to create the shared Redis client")?;
    let sessions = AgentSessionServiceImpl::new(
        session_repo.clone(),
        FoldedMessageService::new(session_repo.clone()),
        // Frames reach this process's viewers through the gateway and every
        // other process's through the Redis log stream (the GraphQL log
        // subscription).
        WorkRegistrationRealtime::new(
            RedisLogStreamRealtime::new(
                ConnectionGatewayAgentSessionRealtime::new(
                    connection_gateway.clone(),
                    session_audience.clone(),
                ),
                redis.clone(),
            ),
            session_repo.clone(),
            work_registration_signal.clone(),
            work_registration_tasks.clone(),
        ),
        // After each finished turn Jev decides whether a generated name has
        // stopped fitting; only then does Haiku propose a new one. Without a
        // System One decision model, names stay as first generated.
        agent_session::domain::name_generation::AdmittedAgentSessionNameGenerator::new(
            agent_session::domain::name_generation::ClassifiedRetitle::new(
                HaikuAgentSessionNameGenerator::new(recorder.clone()),
                system_one::classifier(recorder.clone())?,
            ),
            admission.clone(),
        ),
        turn_observer.clone(),
        lifecycle_publisher.clone(),
        replica,
    );

    // Sessions with a command admitted but not yet resolved - shared with
    // every provider whose idle reaper closes a session's transport on its
    // own schedule, so a reaper never pulls the transport out from under a
    // command already on its way in. Built before the container managers
    // below (which read it) and handed to the harness after them (which
    // marks and clears it); nothing else needs to know its type.
    let pending_commands = agent_harness::domain::pending::PendingCommands::new();

    // Containers: the sandbox provider (local Docker when a developer has
    // opted in, Daytona otherwise) plus Cursor cloud agents for the `@cursor`
    // bot, routed per session.
    // The Anthropic key rides into every sandbox's environment; without it the
    // runtime has no model provider at all (`container/opencode.json` enables
    // only `anthropic`), so managed sessions would advertise no models and
    // fail every prompt.
    if config.anthropic_api_key.trim().is_empty() {
        tracing::warn!(
            "ANTHROPIC_API_KEY is unset: managed sandboxes have no model provider; external agent sessions are unaffected"
        );
    }
    // A sandbox calls Anthropic directly on this key, outside the metered
    // transport, so no prepaid hold could cover it: prepaid deployments give
    // managed sandboxes no model provider.
    // With the sandbox model proxy on, sandboxes get no key at all: their
    // Anthropic client is pointed at the egress's metered route and signs in
    // with the session egress token, so every call is a funded run charged to
    // the session owner (`sandbox_model_proxy.rs`).
    let anthropic_api_key = if config.sandbox_model_proxy_enabled {
        tracing::info!("managed sandboxes reach models through the metered egress route");
        AnthropicApiKeySecret::metered_egress()
    } else if ai_usage::config::requires_prepaid_financial_scope() {
        tracing::warn!("prepaid AI: managed sandboxes get no Anthropic key and cannot run models");
        AnthropicApiKeySecret::new(String::new())
    } else {
        AnthropicApiKeySecret::new(config.anthropic_api_key.clone())
    };
    // Sandbox time comes out of the same prepaid credits as AI: wherever AI
    // is prepaid, each agent37 sandbox holds the owner's credit before it
    // starts and settles the minutes it ran (`sandbox_billing.rs`).
    let sandbox_billing = if sandbox_provider::selects_agent37(
        config.sandbox_provider.value(),
        config.dev_dangerous_local_containers,
    )? {
        sandbox_billing::from_config(
            ai_usage::config::requires_prepaid_financial_scope(),
            config.auth_service_client()?,
            &pool,
            PgAgentSessionRepo::new(pool.clone(), session_registrar.clone()),
        )?
    } else {
        None
    };
    // The chats' opencode runners, when the runner template is set: the
    // same agent37 account and the same sandbox-time billing.
    let opencode_runner = sandbox_provider::agent37_runner(
        &config,
        &pending_commands,
        &anthropic_api_key,
        sandbox_billing.clone(),
    )?;
    // An idle coding sandbox is saved here, then deleted (owner rule,
    // 2026-12-02: a sandbox bills only while someone is using it).
    let workspace_archives: std::sync::Arc<dyn agent_harness::outbound::agent37::WorkspaceArchives> =
        std::sync::Arc::new(workspace_archives::S3WorkspaceArchives::new(
            macro_aws_config::s3_client().await,
            config.agent_session_changes_bucket.clone(),
        ));
    let agent37 = sandbox_provider::agent37_containers(
        &config,
        &pending_commands,
        &anthropic_api_key,
        sandbox_billing,
        workspace_archives,
    )?;
    sandbox_provider::refuse_unbilled_sandboxes(
        ai_usage::config::requires_prepaid_financial_scope(),
        agent37.is_some(),
        config.dev_dangerous_local_containers,
        !config.daytona_api_key.trim().is_empty(),
    )?;
    // The sandboxed coding agent is offered (listed in the app and to the AI)
    // only where a sandbox provider actually runs for it: agent37, or local
    // Docker on a developer's stack. Daytona, the unset default, does not
    // count: a deployment without its key would list an agent that cannot
    // start.
    let sandboxed_coder_offered = agent37.is_some() || config.dev_dangerous_local_containers;
    // agent37 sandboxes run off this network and reach only the public egress
    // site; local Docker ones stay on the in-network address.
    let remote_sandboxes = agent37.is_some();
    let sandbox = if let Some(selected) = agent37 {
        selected
    } else if config.dev_dangerous_local_containers {
        if !matches!(config.environment, Environment::Local) {
            anyhow::bail!("DEV_DANGEROUS_LOCAL_CONTAINERS is only allowed when ENVIRONMENT=local");
        }
        let network = config.local_container_network.trim();
        if network.is_empty() {
            anyhow::bail!(
                "LOCAL_CONTAINER_NETWORK is required when DEV_DANGEROUS_LOCAL_CONTAINERS is set"
            );
        }
        HarnessContainers::Local(LocalContainerManager::new(LocalSettings {
            docker_binary: config.local_container_docker_binary.clone(),
            image: config.local_container_image.clone(),
            network: network.to_owned(),
            anthropic_api_key: anthropic_api_key.clone(),
        }))
    } else {
        // Credential-less boot is deliberate: external sessions need no
        // sandbox at all. A Daytona spawn without a key fails at spawn time
        // instead, loudly.
        if config.daytona_api_key.trim().is_empty() {
            tracing::warn!(
                "DAYTONA_API_KEY is unset: Daytona-backed sandboxes are unarmed; external agent sessions are unaffected"
            );
        }
        HarnessContainers::Daytona(DaytonaContainerManager::new(
            DaytonaSettings {
                api_url: config.daytona_api_url.clone(),
                api_key: DaytonaApiKeySecret::new(config.daytona_api_key.clone()),
                snapshot: Snapshot::new(config.daytona_snapshot.clone()),
                anthropic_api_key,
            },
            pending_commands.clone(),
        ))
    };
    let container_shutdown = sandbox.clone();

    // Channel attachments reach a prompt as links the agent can fetch, so
    // the trigger router needs to know where static files are served from.
    let static_file_links = StaticFileLinks::new(StaticFileServiceUrl::new()?.to_string());

    // Tracks event publishes the in-memory agent's tool context starts;
    // closed and drained on shutdown so nothing is dropped mid-publish.
    let event_broker_tracker = tokio_util::task::TaskTracker::new();
    // MCP connections: the same rows the chat tool path reads, so an app
    // connected in Macro is an app the sandbox can reach, with nothing to
    // keep in sync. The rows hold no secrets - Pipedream owns the grants.
    let mcp_connections = Arc::new(PgConnectionRepo::new(pool.clone()));
    // Custom MCP servers - the ones a person added by URL - in the same rows
    // agent_harness_service::cognition manages, under the same encryption key, so
    // the proxy can refresh a stored grant and persist what comes back. GitHub
    // is authorized by the account link instead.
    let mcp_credentials_key = AesKey::try_from(config.mcp_credentials_key_secret_name.as_ref())
        .context("invalid MCP credentials encryption key")?;
    // Custom connection logins are sealed under a KMS envelope (a fresh data
    // key per login, bound to its team and connection). Without the key no
    // login is stored or opened: connections can be started, never used.
    // The same key seals worker webhook calls' bodies under their own
    // purpose; without it the webhooks take no calls (503).
    let (connection_sealer, delivery_sealer): (
        Arc<dyn custom_connections::domain::ports::SecretSealer>,
        Arc<dyn custom_connections::domain::ports::SecretSealer>,
    ) = match config.custom_connections_kms_key_id() {
        Some(key) => {
            use custom_connections::outbound::kms_sealer::{
                KMS_PURPOSE, KmsEnvelopeSealer, WEBHOOK_DELIVERY_PURPOSE,
            };
            let client = aws_sdk_kms::Client::new(&aws_config);
            (
                Arc::new(KmsEnvelopeSealer::new(
                    client.clone(),
                    key.clone(),
                    KMS_PURPOSE,
                )),
                Arc::new(KmsEnvelopeSealer::new(
                    client,
                    key,
                    WEBHOOK_DELIVERY_PURPOSE,
                )),
            )
        }
        None => {
            tracing::warn!(
                "CUSTOM_CONNECTIONS_KMS_KEY_ID is not set; custom connection logins cannot be stored and worker webhooks take no calls"
            );
            (
                Arc::new(custom_connections::domain::ports::NoSealer),
                Arc::new(custom_connections::domain::ports::NoSealer),
            )
        }
    };
    let linked_github = Some(config.linked_github_tokens()?);
    let mcp_servers = Arc::new(NativeServerStore::new(
        PgServerRepo::new(pool.clone(), mcp_credentials_key),
        linked_github.clone(),
    ));

    // The client that addresses the connections provider's MCP, chosen and
    // built from the same settings `agent_harness_service::cognition` uses.
    let connections_provider =
        ConnectionsProvider::from_setting(config.connections_provider.value())?;
    let composio = match (
        connections_provider,
        config.composio_api_key_secret_name.0.as_ref(),
    ) {
        (ConnectionsProvider::Composio, Some(api_key)) => Some(ComposioConfig {
            api_key: api_key.as_ref().to_owned(),
            api_url: pipedream_mcp::outbound::composio::DEFAULT_API_URL.to_owned(),
            callback_url: None,
        }),
        _ => None,
    };
    let build_pipedream = || -> anyhow::Result<Option<PipedreamClient>> {
        Ok(Some(
            PipedreamClient::new(PipedreamConfig {
                client_id: config.pipedream_client_id.to_string(),
                client_secret: config.pipedream_client_secret.to_string(),
                project_id: config.pipedream_project_id.to_string(),
                environment: config.pipedream_environment.clone(),
                api_url: config.pipedream_api_url.clone(),
                mcp_url: config.pipedream_mcp_url.clone(),
                // Only Connect tokens carry allowed origins, and this service never
                // mints one: connecting apps stays in the app.
                allowed_origins: Vec::new(),
            })
            .context("failed to build Pipedream client")?,
        ))
    };
    // Workers' connected-app calls run through their own client of the same
    // provider, counted with every other Composio call so their cost shows.
    let worker_connections_provider =
        ConnectionsClient::select(connections_provider, build_pipedream, composio.clone())?.map(
            |client| {
                Arc::new(client.with_usage(Arc::new(
                    pipedream_mcp::outbound::composio::PgUsageRecorder::new(pool.clone()),
                )))
            },
        );
    // Scheduled posts go out through the same provider, counted like other
    // Composio calls (`crates/content_scheduler`).
    let content_connections =
        ConnectionsClient::select(connections_provider, build_pipedream, composio.clone())?.map(
            |client| {
                Arc::new(client.with_usage(Arc::new(
                    pipedream_mcp::outbound::composio::PgUsageRecorder::new(pool.clone()),
                )))
            },
        );
    let connections = ConnectionsClient::select(connections_provider, build_pipedream, composio)?
        .context("no connections provider is configured")?;
    // Amalgament: upstream's Macro Connect backend (`ConnectorBackends`) is
    // not wired here. Grants live with the connections provider chosen above
    // (Pipedream or Composio), whose calls are counted.

    // Session egress reaches only public addresses, except on a local stack
    // whose MCP and preview services sit on the compose network.
    let mcp_address_policy =
        mcp_client::outbound::guarded_http::AddressPolicy::for_environment(config.environment);
    let mcp_http = mcp_client::outbound::guarded_http::McpHttp::new(mcp_address_policy)?;

    // Every session's MCP servers: Macro's own under the reserved `macro`
    // slug, the owner's custom servers by URL key, then the owner's Pipedream
    // connections. The `macro` credential is signed inline with the same key
    // authentication_service holds; what this process hands out is always
    // single-user and minutes from expiry.
    let mcp_credentials = WithMacroMcp::new(
        WithCustomMcp::new(
            PipedreamMcpCredentials::new(Arc::clone(&mcp_connections), connections),
            Arc::clone(&mcp_servers),
            mcp_http.clone(),
        ),
        MacroApiTokenSigner::new(
            pool.clone(),
            config.macro_api_token_issuer.as_ref(),
            config.macro_api_token_private_secret_key.as_ref(),
        ),
        macro_mcp_endpoint(&McpServiceUrl::new()?).context("MCP service endpoint is not a URL")?,
        // The gate on cleartext: a local stack's mcp-service is dialed across
        // the compose bridge, where TLS would be theater, and so is a
        // single-host deployment's when MACRO_MCP_ALLOW_HTTP is on. Everywhere
        // else, an http URL refuses to boot.
        mcp_upstream_allows_http(
            &config.environment,
            config::MacroMcpAllowHttp::new()
                .as_ref()
                .and_then(|setting| setting.value()),
        ),
    )
    .context("the macro MCP upstream is misconfigured")?;

    // The egress proxy: one binary today, its own listener from the start.
    // Shared with the in-memory runtime, which calls it directly rather than
    // through that listener.
    // Tool calls in a turn somebody other than the owner prompted wait here
    // for the owner. The rows and their NOTIFY wake a hold on whichever
    // replica serves it; each state lands in the session's log for its
    // viewers, and a call that starts waiting notifies the owner.
    // The harness hears about each held call too, to tell the thread that
    // prompted the turn; it is built later, so it binds late.
    let held_tool_calls = Arc::new(LateBoundHeldToolCallObserver::new());
    // Each owner's Ask first choice (owner decision, 2026-11-20): in a turn
    // they prompted, a call that changes things waits for their card unless
    // they turned it off. Read by the egress proxy and the in-app tool gate.
    let ask_first_settings: Arc<dyn agent_egress::domain::ports::OwnerAskFirst> = Arc::new(
        agent_egress::outbound::ask_first::SessionAskFirst(session_repo.clone()),
    );
    let tool_approvals = Arc::new(ToolApprovalService::new(
        PgToolApprovalStore::new(pool.clone()),
        PgToolApprovalSignals::spawn(pool.clone()),
        SessionToolApprovalAnnouncer::new(
            sessions.clone(),
            IngressAgentSessionNotifier::new(Arc::clone(&notifications)),
            held_tool_calls.clone(),
        ),
    ));
    // Connected apps' actions for public MCP clients: the same rows, sharing
    // rules and provider client workers use (`public_mcp::connections`).
    let mcp_connection_calls = match &worker_connections_provider {
        Some(provider) => {
            let roles: Arc<dyn pipedream_mcp::domain::ports::SupportRoles> =
                match config.auth_service_client()? {
                    Some(client) => Arc::new(
                        cognition::connection_sharing::CachedSupportRoles::new(Arc::new(
                            cognition::connection_sharing::PlatformSupportRoles::new(client),
                        )),
                    ),
                    None => Arc::new(public_mcp::connections::UnknownSupportRoles),
                };
            Some(Arc::new(public_mcp::connections::McpConnections::new(
                Arc::new(
                    pipedream_mcp::domain::service::sharing::ConnectionSharing::new(
                        Arc::clone(&mcp_connections),
                        Arc::clone(provider),
                        roles,
                    ),
                ),
                Arc::new(public_mcp::connections::ProviderBackend(Arc::clone(
                    provider,
                ))),
                Arc::new(public_mcp::connections::ProcessGates),
                Arc::new(public_mcp::connections::ProfileNames(pool.clone())),
            )))
        }
        None => None,
    };
    // One outside-action meter for session egress, chat connectors, and the
    // native tools that write to outside apps (installed process-wide).
    let session_origins: Arc<dyn outside_actions::SessionOrigins> = Arc::new(
        PgAgentSessionRepo::new(pool.clone(), session_registrar.clone()),
    );
    let outside_meter = outside_actions::from_config(&config, session_origins.clone())?;
    // Sharing a custom MCP server with the owner's team: one gate for the
    // session proxy, the advertised servers and the tools.
    let sharing_support_roles = agent_harness_service::cognition::connection_sharing::support_roles(
        config.auth_service_client()?,
    );
    let server_sharing = Arc::new(mcp_client::domain::service::sharing::ServerSharing::new(
        Arc::clone(&mcp_servers),
        sharing_support_roles.clone(),
    ));
    ai_tools::mark_mcp_server_sharing_wired();
    match &outside_meter {
        Some(meter) => {
            ai_toolset::outside::install(meter.clone());
        }
        // Off by configuration: say so, or agents' outside actions are
        // refused as unchecked.
        None => ai_toolset::outside::declare_unmetered(),
    }
    // Do-not-contact for every connected-app call agents make, metered or not.
    agent_harness_service::contact_gate::install(Arc::new(crm::domain::dnd::DndGate::new(
        crm::outbound::dnd::PgDndRepo::new(pool.clone()),
    )));
    // A worker's fetch through a custom connection is the same outside
    // action; with the meter off, every fetch is refused.
    let worker_outside: Arc<dyn workspace_workers::domain::run::ports::WorkerOutsideMeter> =
        match &outside_meter {
            Some(meter) => meter.clone(),
            None => Arc::new(workspace_workers::domain::run::ports::RefuseOutsideCalls),
        };
    let outside_actions =
        outside_meter.map(|meter| meter as Arc<dyn agent_egress::domain::ports::OutsideActions>);
    // A sandboxed coder's code project, read through the egress. Filled once
    // code projects are composed below; with them off it serves nothing.
    let code_project_sources = Arc::new(code_project_sources::CodeProjectSources::default());
    let egress = Arc::new(
        EgressServiceImpl::new(
            StoredTokenSessionAuthority::new(PgAgentSessionRepo::new(
                pool.clone(),
                session_registrar,
            )),
            mcp_credentials,
            GithubAppTokens::new(InstallationTokenService::new(
                InstallationTokenConfig {
                    client_id: config.github_sync_app_client_id.clone(),
                    private_key_pem: config.github_sync_app_pem_secret_key.as_ref().to_owned(),
                },
                PgGithubSyncRepo::new(pool.clone()),
                GithubSyncClientImpl::default(),
            )),
            ReqwestForwarder::new(mcp_address_policy)?,
        )
        .with_preview_mcp(
            url::Url::parse(&format!(
                "{}/mcp",
                macro_service_urls::PreviewGatewayUrl::new()?
            ))?,
            matches!(config.environment, Environment::Local),
        )?
        .with_owner_approvals(Arc::clone(&tool_approvals))
        .with_ask_first(Arc::clone(&ask_first_settings))
        .with_actor_mcp(Arc::new(
            agent_egress::outbound::actor_mcp::HttpActorMcpTransport::new(mcp_address_policy)?,
        ))
        // A sandboxed coder lists only the core of Macro's tools when its
        // session's internal server offers code mode, which a Deno runtime
        // turns on (`code_runner` below); the full catalog outgrows its
        // model's prompt. The egress cuts only a full listing, so where the
        // public MCP itself serves code mode the sandbox gets that instead.
        .with_compact_sandbox_catalog(config.deno_binary.is_some())
        // Macro's own MCP server and the preview gateway are addressed by this
        // deployment's configuration, never by a person or a request, and on a
        // single-host deployment they sit on its private network. Only those
        // two go through transports without the public-address rule.
        .with_deployment_upstreams(
            macro_mcp_endpoint(&McpServiceUrl::new()?)
                .context("MCP service endpoint is not a URL")?,
            ReqwestForwarder::new(mcp_client::outbound::guarded_http::AddressPolicy::AnyAddress)?,
            Arc::new(
                agent_egress::outbound::actor_mcp::HttpActorMcpTransport::new(
                    mcp_client::outbound::guarded_http::AddressPolicy::AnyAddress,
                )?,
            ),
        )
        .with_outside_actions(outside_actions.clone())
        .with_send_check(Arc::new(
            agent_harness_service::contact_gate::EgressSendCheck,
        ))
        // Custom MCP servers teammates shared: every call passes the share
        // gate, which refuses a routine or any turn nobody is present for.
        .with_shared_servers(Arc::new(
            agent_egress::outbound::shared_mcp::SharedMcpServers::new(
                server_sharing.clone(),
                Arc::clone(&mcp_servers),
                mcp_http.clone(),
                Arc::new(outside_actions::SessionAttendance(session_origins.clone())),
            ),
        ))
        .with_code_project_git(Some(Arc::clone(&code_project_sources)
            as Arc<dyn agent_egress::domain::ports::CodeProjectGit>))
        // Sandboxed coding agents' model calls, metered and charged to each
        // session's owner; `None` (the default) serves nothing at the route.
        .with_metered_models(sandbox_model_proxy::from_config(
            config.sandbox_model_proxy_enabled,
            config.enable_ai_usage_enforcement == ai_usage::AiUsageEnforcement::EveryFeature,
            config.auth_service_client()?,
            &pool,
        )?),
    );

    // The proxy's public address, read once: the provisioner builds the
    // advertised server URLs from it and the in-memory client reads them back
    // against it, so the two must be the same string.
    let egress_base_url = AgentHarnessEgressUrl::new()?.to_string();

    // Notion imports started from sessions, public MCP, and the cognition
    // routes share these jobs and hand their runs over on shutdown.
    // Proposing an import mapping runs the model once, as a funded run on
    // prepaid deployments; without funding those proposals are refused.
    let import_funding: Option<Arc<dyn agent::FundedRuns>> = match config
        .enable_ai_usage_enforcement
    {
        ai_usage::AiUsageEnforcement::EveryFeature => config.auth_service_client()?.map(|client| {
            Arc::new(ai_billing::outbound::prepaid_run::PrepaidRun::new(
                pool.clone(),
                client,
            )) as Arc<dyn agent::FundedRuns>
        }),
        _ => None,
    };
    let import_jobs = ai_tools::ImportJobs::new().with_funding(import_funding.clone());
    let tool_context = ai_tools::build_tool_service_context_from_env(
        pool.clone(),
        event_broker_tracker.clone(),
        import_jobs.clone(),
        config.enable_ai_usage_enforcement,
        config.ai_pricing(),
        recorder.clone(),
        config.auth_service_client()?,
        linked_github,
        // Lets agent sessions' `SendEmail` name a verified send-as alias in `from`.
        email::outbound::GmailSenderProvider::new(
            gmail_client::GmailClient::without_watch(),
            email::outbound::GmailTokenProviderImpl::lazy(
                redis.clone(),
                config
                    .auth_service_client()?
                    .context("the authentication service client is not configured")?,
            ),
        ),
        // RunAppAction counts against the same Redis limit as the app.
        workspace_apps::domain::ports::DynQueryRateLimit::new(
            workspace_apps::outbound::query_rate_limit::SharedQueryRateLimit(
                rate_limit::RateLimitServiceImpl {
                    repo: rate_limit::RedisRateLimitAdapter { redis: redis.clone() },
                },
            ),
        ),
    )
    .await
    .context("failed to build the in-memory agent tool context")?;
    // A worker run from a routine's session, or a turn no person prompted,
    // runs only a version a person approved to run on its own.
    let mut tool_context = tool_context;
    tool_context.workers_tool_context = tool_context
        .workers_tool_context
        .clone()
        .with_turns(Arc::new(outside_actions::SessionTurns(
            session_origins.clone(),
        )));
    tool_context.mcp_server_tool_context =
        tool_context.mcp_server_tool_context.clone().with_sharing(
            mcp_client::inbound::toolset::sharing::McpServerSharingToolContext::wired(
                Arc::clone(&mcp_servers),
                sharing_support_roles,
                Arc::new(outside_actions::SessionTurns(session_origins)),
            )
            .with_app_origin(macro_service_urls::AppServiceUrl::new()?.to_string()),
        );
    tool_context.connection_tool_context = tool_context
        .connection_tool_context
        .clone()
        .with_custom_servers(server_sharing.clone());
    let service_shutdown = tokio_util::sync::CancellationToken::new();
    // A closed financial run survives a process exit. Every replica may scan;
    // the funding adapter serializes each run and platform settlement replays.
    let platform_settlement =
        if config.enable_ai_usage_enforcement == ai_usage::AiUsageEnforcement::EveryFeature {
            config.auth_service_client()?.map(|client| {
                // Research runs a host left open settle on the same bridge.
                tokio::spawn(ai_billing::inbound::run_research_settlement_worker(
                    ai_billing::outbound::pg_research_funding::PgResearchFunding::new(
                        pool.clone(),
                        client.clone(),
                    ),
                    service_shutdown.clone(),
                ));
                tokio::spawn(ai_billing::inbound::run_platform_settlement_worker(
                    ai_billing::outbound::PgPlatformFunding::new(pool.clone(), client),
                    service_shutdown.clone(),
                ))
            })
        } else {
            None
        };
    // Workers exist only when switched on; off, nothing of them runs.
    let workers = if config.workers_enabled {
        Some(
            workers::start(
                workers::WorkersParts {
                    pool: pool.clone(),
                    deno_binary: config.deno_binary.clone(),
                    access: tool_context
                        .databases_tool_context
                        .entity_access_service
                        .clone(),
                    data: ai_tools::build_workers_data(
                        pool.clone(),
                        &tool_context.databases_tool_context,
                        tool_context.soup_service.clone(),
                    ),
                    meter: Arc::new(workers::PurchaseCheckMeter::new(
                        config.auth_service_client()?,
                    )),
                    outside: worker_outside,
                    sealer: connection_sealer,
                    delivery_sealer,
                    connections: Arc::new(
                        workers::HostConnections::new(
                            Arc::clone(&mcp_connections),
                            worker_connections_provider,
                        )
                        .with_unsubscribe_links(
                            crm::outbound::dnd::PgDndRepo::new(pool.clone()),
                            ai_tools::unsubscribe_public_base(),
                        ),
                    ),
                    crm: ai_tools::build_worker_crm(
                        pool.clone(),
                        &tool_context.databases_tool_context,
                        &tool_context.pipeline_tool_context,
                    ),
                    custom_connections_for_all: config.custom_connections_for_all,
                },
                service_shutdown.clone(),
                &event_broker_tracker,
            )
            .await?,
        )
    } else {
        None
    };
    let code_projects = if config.code_projects_enabled {
        let namespace = config
            .code_projects_namespace
            .clone()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "CODE_PROJECTS_NAMESPACE is required when code projects are enabled"
                )
            })?;
        let token = config
            .cf_artifacts_token
            .clone()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!("CF_ARTIFACTS_TOKEN is required when code projects are enabled")
            })?;
        // The Cloudflare account that owns the Artifacts namespace: 32 hex
        // characters, from configuration, never a constant in the binary.
        let account = config
            .code_projects_account_id
            .clone()
            .filter(|value| {
                value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "CODE_PROJECTS_ACCOUNT_ID must be a 32-character hex account id when code projects are enabled"
                )
            })?;
        let cache = std::path::PathBuf::from(&config.code_projects_cache_dir);
        std::fs::create_dir_all(&cache)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o700))?;
        }
        let project_repo = Arc::new(code_projects::outbound::pg_code_repo::PgCodeRepo::new(
            pool.clone(),
        ));
        let artifacts = Arc::new(code_projects::outbound::artifacts_rest::ArtifactsRest::new(
            &account, token,
        )?);
        let purge_repo = Arc::clone(&project_repo);
        let purge_artifacts = Arc::clone(&artifacts);
        let purge_shutdown = service_shutdown.clone();
        tokio::spawn(async move {
            let mut ticks = tokio::time::interval(std::time::Duration::from_secs(3600));
            loop {
                // Stops between sweeps on shutdown; a sweep in flight ends
                // with the process and its row locks roll back.
                tokio::select! {
                    () = purge_shutdown.cancelled() => break,
                    _ = ticks.tick() => {}
                }
                match purge_repo.purge_due(purge_artifacts.as_ref()).await {
                    Ok(count) if count > 0 => tracing::info!(count, "expired code projects purged"),
                    Ok(_) => {}
                    Err(error) => tracing::error!(%error, "code project purge failed"),
                }
            }
        });
        let service = code_projects::domain::service::CodeProjectService::new(
            project_repo,
            artifacts,
            Arc::new(code_projects::outbound::git_writer::GitWriter::new(cache)),
            Arc::new(code_projects::outbound::secret_scanner::PatternSecretScanner),
            namespace,
        );
        // A project of kind worker runs only where workers do. With workers
        // off it stays files and history, and nothing of it runs.
        let service = if workers.is_some() {
            service.with_worker_runtime(Arc::new(
                agent_harness_service::project_workers::ProjectWorkerRuntime::new(
                    tool_context.workers_tool_context.service.clone(),
                ),
            ))
        } else {
            service
        };
        Some(Arc::new(service))
    } else {
        None
    };
    tool_context.code_projects_tool_context.service = code_projects.clone();
    if let Some(service) = &code_projects {
        code_project_sources.install(
            Arc::clone(service),
            tool_context.code_projects_tool_context.access.clone(),
        );
    }
    // EditWorker on a project-built worker saves the project's files.
    tool_context.workers_tool_context = tool_context.workers_tool_context.clone().with_projects(
        agent_harness_service::project_workers::worker_projects(
            code_projects.clone(),
            tool_context
                .databases_tool_context
                .entity_access_service
                .clone(),
        ),
    );
    if code_projects.is_some() {
        // Only now are the code-project tools offered; every toolset below
        // is assembled after this line.
        ai_tools::mark_code_projects_wired();
    }
    // The AI tools run workers on the same run service as the routes, whose
    // sandbox and run tokens serve the run calls. Off, RunWorker says so.
    if let Some(workers) = &workers {
        // Custom connections are only for workers: with them off,
        // CreateCustomConnection is never offered.
        ai_tools::mark_custom_connections_wired();
        // With custom connections for every member, the AI lists and calls
        // the team's confirmed ones (`CUSTOM_CONNECTIONS_FOR_ALL`); off, no
        // host is offered those tools. Installed before any toolset is built.
        if let Some(uses) = workers.connection_use() {
            custom_connections::domain::ai_use::install(uses);
            // The AI's CreateCustomConnection and the team settings tool
            // follow the same switch as the routes.
            custom_connections::domain::service::allow_members_creating();
        }
        tool_context.workers_tool_context = tool_context
            .workers_tool_context
            .clone()
            .with_runs(workers.runs());
    }
    // Chat is composed after workers, so its tools can be handed the
    // workers' run service.
    let cognition_runtime = agent_harness_service::cognition::build(
        agent_harness_service::cognition::config::Config::from_env()?,
        pool.clone(),
        event_broker_tracker.clone(),
        import_jobs.clone(),
        outside_actions,
        workers.as_ref().map(|workers| {
            workers.runs() as Arc<dyn workspace_workers::inbound::toolset::WorkerRuns>
        }),
        code_projects.clone(),
        mcp_http,
        server_analytics.clone(),
    )
    .await
    .context("failed to compose cognition APIs")?;
    let cognition_router = cognition_runtime.router.clone();
    let code_scratch = tempfile::tempdir()?;
    let code_runner = match &config.deno_binary {
        Some(binary) => {
            let runner = code_execution::outbound::deno::DenoRunner::new(
                binary.into(),
                code_scratch.path().to_owned(),
                128,
            )
            .await
            .map_err(|error| anyhow::anyhow!("invalid Deno runtime: {error}"))?;
            let runner: Arc<dyn code_execution::domain::CodeRunner> = Arc::new(runner);
            // Public MCP runs get their own admission budget so external
            // clients cannot exhaust the slots agent sessions rely on.
            let public = code_execution::domain::ExecutionService::new(
                Arc::clone(&runner),
                code_execution::domain::Limits {
                    max_running: 4,
                    max_queued: 8,
                    ..Default::default()
                },
            )?;
            // Routines get their own budget too, below the host's priority and
            // with a CPU limit, so unattended code can't crowd out sessions.
            let routines = code_execution::domain::ExecutionService::new(
                Arc::clone(&runner),
                code_execution::domain::Limits {
                    max_running: ROUTINE_CODE_SLOTS,
                    max_queued: 16,
                    max_cpu: Some(std::time::Duration::from_secs(10)),
                    background: true,
                    // A routine step is reviewed code that may update every
                    // row it was given, one call each; only a runaway loop
                    // gets this far.
                    max_calls_per_operation: ROUTINE_CALLS_PER_OPERATION,
                    ..Default::default()
                },
            )?;
            let checker = code_execution::outbound::deno::check::DenoChecker::new(
                binary.into(),
                code_scratch.path().join("checks"),
                2,
                code_execution::domain::Limits::default().max_source_bytes,
            )
            .await
            .map_err(|error| anyhow::anyhow!("invalid Deno type checker: {error}"))?;
            Some((
                code_execution::domain::ExecutionService::new(
                    runner,
                    code_execution::domain::Limits::default(),
                )?,
                public,
                routines,
                Arc::new(checker),
            ))
        }
        None => None,
    };
    // Routine code steps run as their owner on the routines' executor.
    let routine_code = match &code_runner {
        Some((_, _, routines, checker)) => Some(
            routine_code::SdkRoutineCode::new(
                Arc::new(routines.clone()),
                Arc::clone(checker) as Arc<dyn code_execution::domain::ProgramChecker>,
                MacroApiTokenSigner::new(
                    pool.clone(),
                    config.macro_api_token_issuer.as_ref(),
                    config.macro_api_token_private_secret_key.as_ref(),
                ),
                code_mode::sdk_endpoints()?,
                Arc::clone(&recorder),
                tool_context.cognition_tool_context.service.clone(),
                Arc::new(routine_code::CalendarTimeZones(Arc::clone(
                    &tool_context.calendar_tool_context.occurrences,
                ))),
            )
            .with_slots(ROUTINE_CODE_SLOTS)
            // Rewrites are the routine owner's work, funded like imports.
            .with_funding(import_funding.clone()),
        ),
        None => None,
    };
    let (http_listening, http_ready) = tokio::sync::watch::channel(false);
    let scheduling_runtime = scheduling::build(
        scheduling::config::Config::from_env()?
            .resolve_remote_secrets(Environment::new_or_prod(), &secrets)
            .await
            .context("failed to resolve scheduling secrets")?,
        // Amalgament: event routines run only with the outside-action meter.
        config.amalgament_outside_actions,
        pool.clone(),
        std::net::SocketAddr::from(([127, 0, 0, 1], config.port)),
        routine_code,
        http_ready,
        Arc::clone(&notifications),
        search_service_client::SearchServiceClient::new(
            config.document_storage_service_auth_key.clone(),
            macro_service_urls::DocumentStorageServiceUrl::new()?.to_string(),
        ),
        workers.as_ref().map(workers::WorkersRuntime::routines),
        server_analytics.clone(),
        // date_column routines read the tables they watch as their owners.
        Arc::new(scheduling::due_rows::DatabaseDueRows::new(
            tool_context.databases_tool_context.service.clone(),
            tool_context
                .databases_tool_context
                .entity_access_service
                .clone(),
            PrimaryCalendarTimeZones::new(calendar_events::domain::service::CalendarService::new(
                calendar_events::outbound::pg::PgCalendarRepository::new(pool.clone()),
            )),
        )),
    )
    .await?;
    let scheduling_router = scheduling_runtime.router.clone();
    let preview_router = preview::build(
        macro_config::ConfigLoader::load::<preview::config::Config>()?,
        config.database_url.as_ref(),
        pool.clone(),
        service_shutdown.clone(),
        event_broker_tracker.clone(),
    )
    .await
    .map_err(|error| anyhow::anyhow!("{error}"))?;
    // One flag client for every per-user agent rollout.
    let feature_flags = config
        .posthog_api_key
        .value()
        .map(|key| {
            feature_flags::outbound::posthog::PostHogFeatureFlags::new(
                config.posthog_host.value().unwrap_or(DEFAULT_POSTHOG_HOST),
                key.to_owned(),
                std::time::Duration::from_secs(3),
                config.environment,
            )
            .map_err(|error| anyhow::anyhow!("invalid feature flag configuration: {error}"))
        })
        .transpose()?;
    // Suggestion generation sessions' code and tools are limited to reads
    // and their own writes, and background runs that send nothing to what
    // reaches nobody, wherever their credential is used.
    let session_scopes: Arc<dyn code_mode::SessionScopes> = Arc::new(code_mode::HarnessScopes {
        generations: Arc::new(
            suggestion_generation::outbound::pg_generation_repo::PgGenerationRepo::new(
                pool.clone(),
            ),
        ),
        runs: Arc::new(
            suggestions::outbound::pg_suggestion_repo::PgSuggestionRepo::new(pool.clone()),
        ),
    });
    let public_code_mode = match &code_runner {
        Some((_, public, _, _)) => Some(public_mcp::PublicCodeMode {
            service: Arc::new(agent_code_mode::domain::UserCodeModeService::new(
                Arc::new(public.clone()),
                Arc::new(code_mode::UserRunCredentials {
                    correlations: agent_correlation::outbound::PgCorrelationRepository(
                        pool.clone(),
                    ),
                    signer: MacroApiTokenSigner::new(
                        pool.clone(),
                        config.macro_api_token_issuer.as_ref(),
                        config.macro_api_token_private_secret_key.as_ref(),
                    ),
                    endpoints: code_mode::sdk_endpoints()?,
                    scopes: Arc::clone(&session_scopes),
                }),
            )),
        }),
        None => None,
    };
    // A connected agent's delete is held for the person's approval in the
    // workspace (`public_mcp::held_deletes`), shared by the MCP server that
    // holds it and the routes the person decides it on.
    let held_deletes = Arc::new(public_mcp::held_deletes::McpDeleteApprovals::new(
        held_approvals::outbound::pg_held_actions::PgHeldActions::new(pool.clone()),
        Arc::new(tool_context.databases_sql_tool_context.clone())
            as Arc<dyn public_mcp::held_deletes::DeletePreviews>,
        Arc::new(public_mcp::held_deletes::IngressHeldNotices(Arc::clone(
            &notifications,
        ))),
        &macro_service_urls::AppServiceUrl::new()?.to_string(),
    ));
    // A routine's or worker's outward call (a confirmed email or event, a
    // custom-connection write naming a person) is held for its person's
    // approval in the workspace (`outward_holds`). It shares the held
    // deletes' table and approval page, and decides every held action, so a
    // confirmed email or event goes out the moment its person approves it.
    let held_outward = Arc::new(outward_holds::HeldOutward::new(
        held_approvals::outbound::pg_held_actions::PgHeldActions::new(pool.clone()),
        Arc::new(outward_holds::IngressOutwardNotices(Arc::clone(&notifications))),
        &macro_service_urls::AppServiceUrl::new()?.to_string(),
    ));
    held_outward.with_runners(std::collections::HashMap::from([
        (
            outward_holds::SEND_CONFIRMED_EMAIL.to_owned(),
            Arc::new(outward_holds::ConfirmedToolRunner::<
                email::inbound::toolset::SendConfirmedEmail,
                _,
            >::new(
                tool_context.email_tool_context.clone(),
                outward_holds::SEND_CONFIRMED_EMAIL,
            )) as Arc<dyn outward_holds::HeldRunner>,
        ),
        (
            outward_holds::CREATE_CONFIRMED_CALENDAR_EVENT.to_owned(),
            Arc::new(outward_holds::ConfirmedToolRunner::<
                calendar_events::inbound::toolset::CreateConfirmedCalendarEvent,
                _,
            >::new(
                tool_context.calendar_tool_context.clone(),
                outward_holds::CREATE_CONFIRMED_CALENDAR_EVENT,
            )) as Arc<dyn outward_holds::HeldRunner>,
        ),
    ]));
    // A call that needs a person, made by the in-process agent in a turn
    // nobody attends (a routine's run, a routine draft), is held past the
    // turn and runs as the session's own tool the moment its person
    // approves it.
    held_outward.with_native_runner(Arc::new(outward_holds::NativeToolRunner::new(
        ai_tools::tools_for(ai_tools::AiHost::AgentSession).toolset,
        tool_context.clone(),
        Arc::new(outward_holds::RepoHeldSessions(session_repo.clone())),
        Arc::new(outward_holds::IngressOutwardNotices(Arc::clone(&notifications))),
    )));
    outward_holds::install(Arc::clone(&held_outward) as Arc<dyn outward_holds::OutwardHolds>);
    // Scheduled posts: ask each owner to approve, and send approved posts at
    // their time through their connected accounts (`crates/content_scheduler`).
    // Only for people whose `enable-content-scheduler` flag is on, the same
    // PostHog flag the web reads: routes and tools refuse, the tools are not
    // listed, and nothing is asked or sent otherwise. Without a flag key it
    // is off for everyone. Routes and tool lists keep an answer 30 s; the
    // sender reads the flag fresh right before asking and sending.
    let content_gate = Arc::new(content_posts::PostHogContentGate::new(
        feature_flags.clone(),
        content_posts::FLAG_TTL,
    ));
    // The tool lists hide the tools by the same gate
    // (`ai_tools::build_content_tool_context`).
    content_scheduler::domain::gate::install(content_gate);
    let content_tasks = tokio_util::task::TaskTracker::new();
    let content_cancel = service_shutdown.child_token();
    if let Some(proxy) = content_connections {
        let fresh_gate = Arc::new(content_posts::PostHogContentGate::new(
            feature_flags.clone(),
            std::time::Duration::ZERO,
        ));
        let scheduler = Arc::new(
            content_scheduler::domain::scheduler::PostScheduler::new(
                content_scheduler::outbound::pg_post_repo::PgPostRepo::new(pool.clone()),
                content_posts::HeldPostApprovals(Arc::clone(&held_outward)),
                content_scheduler::outbound::connected_apps::ComposioSocialActions::new(
                    Arc::new(PgConnectionRepo::new(pool.clone())),
                    proxy,
                    ai_toolset::outside::meter().cloned(),
                ),
                content_posts::DocumentMedia(tool_context.clone()),
            )
            .with_gate(fresh_gate),
        );
        content_scheduler::inbound::ticker::spawn(
            scheduler,
            content_scheduler::inbound::ticker::EVERY,
            chrono::Utc::now,
            content_cancel.clone(),
            &content_tasks,
            None,
        );
    }
    let public_mcp_router = public_mcp::router(
        &config,
        &secrets,
        tool_context.clone(),
        pool.clone(),
        aws_sdk_kms::Client::new(&aws_config),
        macro_auth::middleware::decode_jwt::JwtValidationArgs::new_with_secret_manager(
            config.environment,
            &secrets,
        )
        .await?,
        event_broker_tracker.clone(),
        service_shutdown.clone(),
        public_mcp::offered_code_mode(
            public_code_mode,
            ai_usage::config::requires_prepaid_financial_scope(),
        ),
        feature_flags
            .clone()
            .map(|flags| {
                anthropic_gateway::brain::BrainRollout::new(
                    agent_credentials::rollout::PgAgentCreators::new(pool.clone()),
                    flags,
                )
            })
            .unwrap_or_default(),
        admission.clone(),
        server_analytics.clone(),
        mcp_connection_calls,
        Some(Arc::clone(&held_deletes) as Arc<dyn public_mcp::held_deletes::DeleteApprovals>),
    )
    .await
    .context("failed to compose public MCP")?;
    // Session tasks are read as the owner through the same services Macro's own tools use.
    let task_directory = agent_harness::outbound::session_tasks::DocumentTaskDirectory::new(
        tool_context.document_tool_context.service.clone(),
        tool_context
            .document_tool_context
            .entity_access_service
            .clone(),
    );
    let owner_tool_gate: Arc<dyn agent_inmem::domain::tool_gate::NativeToolGate> =
        Arc::new(code_mode::ScopedToolGate {
            inner: Arc::new(
                agent_inmem::outbound::approval_gate::OwnerApprovalGate::new(
                    session_repo.clone(),
                    Arc::clone(&tool_approvals),
                )
                .with_ask_first(Arc::clone(&ask_first_settings))
                .with_unattended_holds(Arc::new(outward_holds::UnattendedNativeHolds(
                    Arc::clone(&held_outward) as Arc<dyn outward_holds::OutwardHolds>,
                ))),
            ),
            scopes: Arc::clone(&session_scopes),
        });
    let code_executor = code_runner.as_ref().map(|(runner, _, _, _)| {
        Arc::new(runner.clone()) as Arc<dyn code_execution::domain::ProgramExecutor>
    });
    let code_mode_enabled = code_executor.is_some();
    let execution_store: Arc<dyn agent_code_mode::domain::ExecutionStore> = Arc::new(
        agent_code_mode::outbound::postgres::PgExecutionStore::new(pool.clone()),
    );
    let execution_turns: Arc<dyn agent_code_mode::domain::ExecutionTurns> = Arc::new(
        agent_code_mode::outbound::turns::SessionTurns(session_repo.clone()),
    );
    // A running execution reaches the apps its session's agent was given,
    // through the same egress credential resolution as the agent's own calls.
    let connected_apps = agent_code_mode::domain::connected_apps::ConnectedAppService::new(
        Arc::clone(&execution_store),
        Arc::clone(&execution_turns),
        Arc::new(code_mode::connected_apps::SessionConnectedApps {
            egress: Arc::clone(&egress),
            provisioner: EgressProvisioner::new(
                Arc::clone(&mcp_connections),
                Arc::clone(&mcp_servers),
                egress_base_url.clone(),
            ),
            sessions: session_repo.clone(),
            gate: owner_tool_gate.clone(),
            connectors: tool_context.connector_tool_context.clone(),
            mcp_servers: tool_context.mcp_server_tool_context.clone(),
        }),
    );
    // A program's confirmed send or create waits for the person's own card.
    confirmed_approvals::install(Arc::new(confirmed_approvals::EgressApprovals(Arc::clone(
        &egress,
    ))));
    // A running program's `macro.ui.open`: the prompting person's own tab,
    // through the gateway, within budgets every replica shares.
    let ui_commands = agent_code_mode::domain::ui_commands::UiCommandService::new(
        agent_code_mode::domain::ui_commands::UiCommandPorts {
            store: Arc::clone(&execution_store),
            active: Arc::clone(&execution_turns),
            turns: Arc::new(code_mode::ui_commands::SessionUiTurns(session_repo.clone())),
            flag: Arc::new(code_mode::ui_commands::NavigationFlag(
                feature_flags.clone(),
            )),
            budgets: Arc::new(code_mode::ui_commands::RedisUiBudgets(
                rate_limit::RateLimitServiceImpl {
                    repo: rate_limit::RedisRateLimitAdapter {
                        redis: redis.clone(),
                    },
                },
            )),
            delivery: Arc::new(code_mode::ui_commands::GatewayUiDelivery(
                connection_gateway.clone(),
            )),
        },
        agent_code_mode::domain::ui_commands::NavigableRoutes::generated()
            .context("the generated agent route table does not parse")?,
    );
    let code_mode: Arc<dyn agent_code_mode::domain::SessionCodeMode> =
        Arc::new(agent_code_mode::domain::CodeModeService::new(
            code_executor,
            Arc::new(code_mode::RunCredentials {
                correlations: agent_correlation::outbound::PgCorrelationRepository(pool.clone()),
                signer: MacroApiTokenSigner::new(
                    pool.clone(),
                    config.macro_api_token_issuer.as_ref(),
                    config.macro_api_token_private_secret_key.as_ref(),
                ),
                gate: owner_tool_gate.clone(),
                endpoints: code_mode::sdk_endpoints()?,
                scopes: Arc::clone(&session_scopes),
            }),
            execution_store,
            execution_turns,
            Arc::new(code_mode::images::StaticFileModelImages(
                static_file_service_client::StaticFileServiceClient::with_timeout(
                    config.internal_api_key.clone(),
                    macro_service_urls::StaticFileServiceUrl::new()?.to_string(),
                    std::time::Duration::from_secs(10),
                ),
            )),
        ));
    let session_metadata_realtime = WorkRegistrationRealtime::new(
        ConnectionGatewayAgentSessionRealtime::new(
            connection_gateway.clone(),
            session_audience.clone(),
        ),
        session_repo.clone(),
        work_registration_signal.clone(),
        work_registration_tasks.clone(),
    );
    let auto_archive_settings = agent_session::domain::auto_archive::AutoArchiveService::new(
        session_repo.clone(),
        session_metadata_realtime.clone(),
    );
    let pull_request_archive = agent_session::domain::auto_archive::AutoArchiveService::new(
        session_repo.clone(),
        session_metadata_realtime.clone(),
    );
    let runtime_close_archive = agent_session::domain::auto_archive::AutoArchiveService::new(
        session_repo.clone(),
        session_metadata_realtime.clone(),
    );
    let session_tasks: Arc<dyn agent_session::domain::session_task::SessionTasks> = Arc::new(
        agent_session::domain::session_task::SessionTaskService::new(
            session_repo.clone(),
            session_repo.clone(),
            task_directory,
            agent_harness::outbound::session_tasks::GithubTaskPullRequestLinker::new(
                github::domain::service::PullRequestTaskLinkService::new(PgGithubSyncRepo::new(
                    pool.clone(),
                )),
            ),
            session_metadata_realtime.clone(),
            macro_service_urls::AppServiceUrl::new()?.as_ref(),
        ),
    );
    let session_pull_requests: Arc<dyn agent_session::domain::pull_request::SessionPullRequests> =
        Arc::new(
            agent_session::domain::pull_request::SessionPullRequestService::new(
                session_repo.clone(),
                session_metadata_realtime,
                session_tasks.clone(),
            ),
        );
    // The MCP connector feeds the harness, while review presentation needs that
    // harness. Fill this startup-only cell before any HTTP or agent work is served.
    let reviews_cell = Arc::new(std::sync::OnceLock::new());
    let internal_mcp = internal_mcp::router(
        Arc::new(session_repo.clone()),
        {
            // The egress URL already carries any computer-facing override.
            let mut urls = vec![egress_base_url.as_str()];
            urls.extend(config.external_egress_base_url.as_deref());
            internal_mcp::configured_hosts(&urls)?
        },
        internal_mcp::InternalTools {
            service: session_pull_requests.clone(),
            tasks: session_tasks.clone(),
            code_mode: code_mode_enabled.then(|| code_mode.clone()),
            cognition: tool_context.cognition_tool_context.service.clone(),
            reviews: reviews_cell.clone(),
            gate: owner_tool_gate.clone(),
            app_url: macro_service_urls::AppServiceUrl::new()?.as_str().into(),
            drafts: Some(Arc::clone(&scheduling_runtime.draft_submissions)),
        },
    );
    // One connector for the agent and the telemetry catalog. It pools each
    // server's session for the life of the egress token, so a replaced agent
    // task and the catalog's listing reuse the handshake instead of opening
    // a second set of clients and dropping them when the listing ends.
    let mcp_connector = Arc::new(AcpMcpConnector::new(
        EgressMcpClient::new(Arc::clone(&egress), &egress_base_url)
            .with_external_base_url(config.external_egress_base_url.as_deref())
            .with_internal_mcp(internal_mcp_handler(internal_mcp.clone())),
    ));
    let tool_catalog: Arc<dyn agent_session::domain::ports::SessionToolCatalog> =
        Arc::new(McpToolCatalog::new(Arc::clone(&mcp_connector)));
    let sessions = sessions
        .with_tool_catalog(Arc::clone(&tool_catalog))
        .with_turn_analytics(Arc::new(server_analytics::turns::SessionTurns));

    let mut inmem_engine =
        RigTurnEngine::new(pool.clone(), tool_context.clone()).with_gate(owner_tool_gate);
    // Chats on opencode read the same owner memory and ask the same Auto
    // selector their in-process turns do.
    // Every chat turn, on either engine, stops once it loops on tool calls.
    let runaway = opencode_runtime::runaway_guard(
        config.ai_turn_max_tool_calls.value(),
        config.ai_turn_max_repeats.value(),
    )?;
    tracing::info!(
        max_tool_calls = runaway.max_calls(),
        max_repeats = runaway.max_repeats(),
        "chat turns: the runaway guard's limits"
    );
    let opencode = opencode_runner
        .map(|runner| {
            let egress = sandbox_provider::runner_egress_base_url(
                config.external_egress_base_url.as_deref(),
            )?;
            let memory: Arc<dyn opencode_runtime::OwnerMemory> = inmem_engine.memory();
            let setting = agent_harness::domain::ai_runtime::RuntimeSetting::parse(
                config.ai_runtime_default.value(),
                config.ai_runtime_opencode_owners.value(),
            )?;
            tracing::info!(
                setting_names_anyone = setting.names_anyone(),
                flags_readable = feature_flags.is_some(),
                "opencode runtime: the host setting decides first, then the ai-runtime flag"
            );
            let turn_idle = opencode_runtime::turn_idle(config.opencode_turn_idle_secs.value())?;
            tracing::info!(
                turn_idle_secs = turn_idle.as_secs(),
                "opencode runtime: a turn with no progress for this long is stopped"
            );
            let watchdog = agent_session::domain::session::TurnWatchdog::new(
                turn_idle,
                agent_session::domain::session::DEFAULT_CANCEL_GRACE,
                Arc::new(opencode_runtime::HeldApprovals(PgToolApprovalStore::new(
                    pool.clone(),
                ))),
            );
            anyhow::Ok(opencode_runtime::OpencodeRuntime::new(
                runner,
                egress,
                setting,
                feature_flags.clone(),
                memory,
                inmem_engine.auto_model(),
                watchdog,
                runaway,
            ))
        })
        .transpose()?;
    // Skill routing and the workspace map are on unless their setting says
    // off (`AI_SKILL_ROUTING`, `AI_WORKSPACE_MAP`); where PostHog flags can
    // be read (`auto-skills`, `workspace-map`), the owner's flag decides
    // within on. A deployment with no flag key (the harness on prod) runs
    // both for everyone rather than reading every flag as off.
    {
        use agent_inmem::domain::turn_feature::FeatureSetting;
        let skills = FeatureSetting::parse(config.ai_skill_routing.value())
            .map_err(|error| anyhow::anyhow!("AI_SKILL_ROUTING {error}"))?;
        let map = FeatureSetting::parse(config.ai_workspace_map.value())
            .map_err(|error| anyhow::anyhow!("AI_WORKSPACE_MAP {error}"))?;
        tracing::info!(
            skill_routing = skills.as_str(),
            workspace_map = map.as_str(),
            flags_readable = feature_flags.is_some(),
            "in-app turns: skill routing and the workspace map"
        );
        inmem_engine = inmem_engine
            .with_skill_routing(Arc::new(
                agent_inmem::domain::skill_routing::SettingSkillRouting::new(
                    skills,
                    feature_flags.clone(),
                ),
            ))
            .with_workspace_map(Arc::new(
                agent_inmem::domain::workspace_map::SettingWorkspaceMap::new(
                    map,
                    feature_flags.clone(),
                ),
            ));
    }
    // Prepaid deployments fund each session turn (routines included, which
    // prompt sessions as their owner) as one run the settlement worker charges.
    // Without the bridge client every turn's provider call is refused instead.
    if config.enable_ai_usage_enforcement == ai_usage::AiUsageEnforcement::EveryFeature
        && let Some(client) = config.auth_service_client()?
    {
        inmem_engine = inmem_engine.with_funding(Arc::new(
            ai_billing::outbound::prepaid_run::PrepaidRun::new(pool.clone(), client),
        ));
    }
    let inmem_model_engine: Arc<dyn TurnEngine> = Arc::new(inmem_engine);
    // Normalize uploaded images before any provider sees them. In addition to
    // making local URLs reachable, this supplies the MIME type Gemini requires
    // and decodes formats that providers cannot consume directly.
    let public_base = StaticFilePublicUrl::new()?.parse_url()?;
    let cdn_base = match (&config.environment, macro_aws_config::LocalAwsUrl::new()) {
        (Environment::Local, Some(local_aws)) => format!(
            "{}/{}",
            local_aws.as_ref().trim_end_matches('/'),
            config::StaticStorageBucket::new()?.as_ref(),
        ),
        _ => public_base.as_str().trim_end_matches('/').to_owned(),
    };
    let attachments = static_file::inbound::attachment::StaticFileAttachmentService::new(Arc::new(
        static_file::outbound::CdnStaticFileRepo::new(cdn_base),
    ));
    let inmem_model_engine: Arc<dyn TurnEngine> = Arc::new(StaticFileAttachmentTurnEngine::new(
        inmem_model_engine,
        public_base,
        attachments,
    )?);
    // Cold attaches (fresh spawns and post-restart resumes) rebuild
    // their model context from the same log every frame lands in.
    let frames = Arc::new(LogFrameSource::new(session_repo.clone()));
    let permissions_repo = roles_and_permissions::outbound::pgpool::MacroDB::new(pool.clone());
    let inmem_model_access: Arc<dyn agent_inmem::domain::model_access::InMemModelAccess> = Arc::new(
        agent_inmem::domain::model_access::PermissionModelAccess::new(
            roles_and_permissions::domain::service::UserRolesAndPermissionsServiceImpl::new(
                permissions_repo,
            ),
            ai_usage::config::requires_prepaid_financial_scope(),
        ),
    );
    // Agents' own Anthropic and OpenAI keys, under the Cursor key's CMK this
    // role already decrypts with. Decrypt-only for the same reason as Cursor
    // keys: saving them is the authentication service's job. Only agents
    // whose owner is on a paid plan run on them, and none under prepaid
    // credit: there every turn runs on credits through the gateway.
    let agent_keys: Arc<dyn agent_api_keys::domain::AgentKeys> = Arc::new(
        agent_api_keys::domain::AgentKeyService::new(
            agent_api_keys::outbound::PgAgentKeyRepo::new(pool.clone()),
            agent_api_keys::outbound::KmsAgentKeyCipher::new(AwsKmsCiphertexts::decrypting(
                aws_sdk_kms::Client::new(&aws_config),
            )),
            agent_api_keys::outbound::EntitlementKeyPlans::new(
                ai_billing::composition::pg_entitlement_source(pool.clone()),
            ),
        )
        .with_prepaid_credit(ai_usage::config::requires_prepaid_financial_scope()),
    );
    let inmem_manager = Arc::new(
        InMemAgentManager::new(
            Arc::clone(&inmem_model_engine),
            frames,
            mcp_connector,
            Arc::clone(&inmem_model_access),
        )
        .with_admission(admission.clone())
        .with_agent_keys(Arc::clone(&agent_keys))
        .with_dev_commands(enable_dev_commands),
    );
    let inmem = InMemRuntime {
        manager: Arc::clone(&inmem_manager),
    };
    // The sandbox provider serves every bot but the in-memory one, which the
    // router pulls out by bot id before the provider ever sees it.
    let inmem_sessions = AgentSessionServiceImpl::new(
        session_repo.clone(),
        FoldedMessageService::new(session_repo.clone()),
        NoOpRealtime,
        NoOpAgentSessionNameGenerator,
        turn_observer.clone(),
        lifecycle_publisher.clone(),
        replica,
    )
    .with_tool_catalog(Arc::clone(&tool_catalog))
    .with_turn_analytics(Arc::new(server_analytics::turns::SessionTurns));
    let sandbox_and_inmem = RoutedContainers::new(sandbox, Some(inmem), inmem_sessions)
        .with_opencode(opencode)
        .with_runaway_guard(runaway);

    // Cursor sessions run on their owner's own Cursor account, so there is no
    // deployment-wide key to arm this with: the manager reads each session
    // owner's key at spawn. Decrypt-only — registering keys belongs to the
    // authentication service, and a harness that could encrypt would be a
    // harness whose IAM role grants more than it uses.
    let cursor_keys = PgCursorApiKeys::new(
        pool.clone(),
        KmsCursorApiKeyCipher::new(AwsKmsCiphertexts::decrypting(aws_sdk_kms::Client::new(
            &aws_config,
        ))),
    );
    // Which repositories a session may work on is the owner's question, not
    // the deployment's: the same App credentials the egress proxy mints tokens
    // with, read in the other direction - from the user to their installations.
    let github_token_config = InstallationTokenConfig {
        client_id: config.github_sync_app_client_id.clone(),
        private_key_pem: config.github_sync_app_pem_secret_key.as_ref().to_owned(),
    };
    let reachable_repositories = Arc::new(GithubReachableRepositories::new(
        ReachableRepositoriesService::new(
            github_token_config.clone(),
            PgGithubSyncRepo::new(pool.clone()),
            GithubSyncClientImpl::default(),
        ),
    ));
    let repository_branches = Arc::new(GithubRepositoryBranches::new(
        InstallationTokenService::new(
            github_token_config,
            PgGithubSyncRepo::new(pool.clone()),
            GithubSyncClientImpl::default(),
        ),
    ));
    let session_working_branches: Arc<
        dyn agent_session::domain::working_branch::SessionWorkingBranches,
    > = Arc::new(
        agent_session::domain::working_branch::SessionWorkingBranchService::new(
            session_repo.clone(),
            ConnectionGatewayAgentSessionRealtime::new(
                connection_gateway.clone(),
                session_audience.clone(),
            ),
        ),
    );
    let cursor_manager = CursorContainerManager::new(
        cursor_keys.clone(),
        cursor_api_base_url(),
        session_repo.clone(),
        Arc::clone(&reachable_repositories),
        recorder.clone(),
        PostgresJournal {
            pool: pool.clone(),
            replica,
        },
        pending_commands.clone(),
    )
    // Cursor's own artifact links expire in fifteen minutes, so a
    // walkthrough's screenshots and recordings are re-hosted where every
    // other user-visible blob in Macro lives.
    .with_artifact_store(
        cursor_cloud_agents::outbound::static_file_artifacts::StaticFileArtifactStore::new(
            static_file_service_client::StaticFileServiceClient::new(
                config.internal_api_key.clone(),
                macro_service_urls::StaticFileServiceUrl::new()?.to_string(),
            ),
        ),
    )
    .with_admission(admission.clone())
    // The repository chooser is the owner's work, funded like imports.
    .with_funding(import_funding.clone())
    .with_pull_requests(session_pull_requests.clone())
    .with_working_branches(session_working_branches);
    let codex_connections: Option<Arc<dyn codex_connection::domain::ConnectionService>> = config
        .codex_oauth_kms_key_id()
        .map(|key| {
            let cipher = codex_connection::outbound::cipher::EnvelopeCipher::new(
                aws_sdk_kms::Client::new(&aws_config),
                key,
            )?;
            let repository = codex_connection::outbound::postgres::PostgresRepository::new(
                pool.clone(),
                Arc::new(cipher),
            );
            let provider = codex_cloud_agents::outbound::openai::OpenAi::new()
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            Ok::<Arc<dyn codex_connection::domain::ConnectionService>, anyhow::Error>(Arc::new(
                codex_connection::domain::ConnectionServiceImpl::new(
                    Arc::new(repository),
                    provider,
                ),
            ))
        })
        .transpose()?;
    let codex_provider = codex_cloud_agents::outbound::openai::OpenAi::new()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    let codex_journal_pool = pool.clone();
    let codex_manager = agent_harness::outbound::codex::CodexContainerManager::new(
        Arc::new(codex_provider),
        codex_connections.clone(),
        session_repo.clone(),
        Arc::new(move |id| {
            let journal = Arc::new(
                codex_cloud_agents::outbound::postgres_journal::PgCodexJournal::new(
                    codex_journal_pool.clone(),
                    id,
                    replica,
                ),
            );
            let activated = journal.clone();
            (
                journal,
                Box::new(move |claim| {
                    activated
                        .activate(claim.session, claim.replica, claim.fence)
                        .map_err(|e| {
                            agent_runtime_protocol::domain::ports::TransportError::Client(
                                e.to_string(),
                            )
                            .into()
                        })
                }),
            )
        }),
    )
    .with_pull_requests(session_pull_requests);
    // Fixed system agents retain their deployment defaults. User/team agents
    // are resolved from agent_configs for every trigger so newly-created or
    // edited agents require no service restart.
    let mut fixed_runtimes = vec![(
        bot_id,
        AgentRuntimeConfig {
            kind: AgentKind::SandboxedCoder,
            model: config.harness_model.clone(),
            harness: config.harness_slug.clone(),
            instructions: String::new(),
            mcp_servers: AgentMcpServers::OwnerConnections,
        },
    )];
    fixed_runtimes.push((
        inmem_bot,
        AgentRuntimeConfig {
            kind: AgentKind::InMemory,
            model: config.inmem_model.clone(),
            harness: config.inmem_harness_slug.clone(),
            instructions: String::new(),
            mcp_servers: AgentMcpServers::OwnerConnections,
        },
    ));
    fixed_runtimes.push((
        bot_id::CURSOR_BOT_ID,
        AgentRuntimeConfig {
            kind: AgentKind::Cursor,
            model: config.harness_model.clone(),
            harness: "cursor".to_owned(),
            instructions: String::new(),
            mcp_servers: AgentMcpServers::OwnerConnections,
        },
    ));
    fixed_runtimes.push((
        bot_id::CODEX_BOT_ID,
        AgentRuntimeConfig {
            kind: AgentKind::CodexCloud,
            model: String::new(),
            harness: "codex-cloud".into(),
            instructions: String::new(),
            mcp_servers: AgentMcpServers::Selected {
                servers: Vec::new(),
            },
        },
    ));
    // A fixed runtime whose stored row reads back as another kind would open
    // a sandbox, then reconnect it as an external runtime and strand its
    // queue: HARNESS_BOT_ID must be the sandboxed coder's own bot.
    for (bot, runtime) in &fixed_runtimes {
        anyhow::ensure!(
            runtime.stored_kind(*bot) == runtime.kind,
            "bot {} is configured as {:?} with harness {:?}, but its sessions read back as {:?}",
            bot.as_uuid(),
            runtime.kind,
            runtime.harness,
            runtime.stored_kind(*bot),
        );
    }
    let runtime_directory =
        PgAgentRuntimeDirectory::new(PgBotsRepo::new(pool.clone()), fixed_runtimes.clone());
    // Logged because the failure mode this replaced was silent: a harness that
    // resolved no in-process bot booted healthy, passed its health check, and
    // dropped every in-process-bot mention as ForeignBot with nothing to show
    // for it.
    tracing::info!(
        bots = ?fixed_runtimes.iter().map(|(bot, _)| bot.as_uuid()).collect::<Vec<_>>(),
        in_process_bot = %inmem_bot.as_uuid(),
        environment = %config.environment,
        "agent harness serving bots"
    );
    let containers = RoutedContainerManager::new(
        sandbox_and_inmem,
        cursor_manager,
        codex_manager,
        session_repo.clone(),
    );

    let contacts_ingress = Arc::new(contacts::domain::service::SqsContactsIngress {
        queue: contacts::outbound::ingress::SqsContactsQueue::new(
            aws_sdk_sqs::Client::new(&aws_config),
            macro_queues::ContactsQueue::new().to_string(),
        ),
    });
    // The same message service the storage API composes, so an announcement
    // posted here fans out exactly like a post through the API: channel side
    // effects for channel threads, document comment notifications for
    // discussions, and the common realtime and broker facts for both.
    let side_effects = ChannelSideEffectService::new(
        PgChannelSideEffectContext::new(pool.clone()),
        ConnectionGatewayChannelRealtimePublisher::new(connection_gateway.clone()),
        NotificationChannelSender::new(Arc::clone(&notifications)),
        ContactsChannelDispatcher::new(contacts_ingress),
    )
    .with_macro_event_broker(broker.clone());
    let lexical = LexicalClient::new(
        config.internal_api_key.clone(),
        LexicalServiceUrl::new()?.to_string(),
    );
    let message_realtime = messages::outbound::connection_gateway::ConnectionGatewayMessages(
        connection_gateway.clone(),
    );
    let message_delivery = messages::domain::delivery::ParentMessagePublisher::new(
        channels::domain::message_delivery::ChannelMessageDelivery::new(
            PgChannelsRepo::new(pool.clone()),
            SpawnedChannelEventDispatcher::new(side_effects),
            channels::outbound::pg_channel_reference_share_permissions::PgChannelReferenceSharePermissions::new(
                pool.clone(),
                entity_access.clone(),
            ),
            message_realtime.clone(),
            channels::outbound::pg_agent_creations::PgAgentCreations::new(
                pool.clone(),
            ),
        ),
        messages::domain::delivery::DiscussionDelivery::new(
            messages::outbound::pg_discussion_context::PgDiscussionContext(pool.clone())
                .with_initiatives(
                    initiative::domain::lookup::InitiativeLookup::new(
                        initiative::outbound::PgInitiativeRepo::new(pool.clone()),
                    ),
                    ai_tools::build_properties_service(pool.clone(), entity_access.clone()),
                )
                .with_crm(crm::outbound::lookup::PgCrmParentReader::new(pool.clone())),
            messages::outbound::entity_access_audience::EntityAccessMessageAudience(
                (*entity_access).clone(),
            ),
            message_realtime,
            messages::outbound::notification_sender::MessageNotificationSender(Arc::clone(
                &notifications,
            )),
        )
        .with_sharing(messages::outbound::pg_discussion_context::PgDiscussionContext(pool.clone())),
    );
    let message_service: Arc<dyn messages::domain::api::MessageServiceApi> = Arc::new(
        messages::domain::service::MessageService::new(
            messages::outbound::pg_message_repo::PgMessageRepository::new(pool.clone())
                .with_initiatives(initiative::domain::lookup::InitiativeLookup::new(
                    initiative::outbound::PgInitiativeRepo::new(pool.clone()),
                ))
                .with_crm(crm::outbound::lookup::PgCrmParentReader::new(pool.clone())),
            messages::domain::effects::MessageEffects::new(
                messages::outbound::broker::BrokerMessagePublisher::new(broker.clone()),
                messages::domain::ports::NoMessageEventPublisher,
                message_delivery,
            ),
        )
        .with_group_recipients(channels::domain::group_mentions::ChannelGroupRecipients(
            PgChannelsRepo::new(pool.clone()),
        ))
        .with_mention_extractor(lexical_mention_extractor::LexicalMentionExtractor::new(
            Arc::new(lexical.clone()),
        ))
        .with_references(
            messages::outbound::entity_access_audience::EntityAccessMessageReferences(
                (*entity_access).clone(),
            ),
        ),
    );
    let announcer = MessageAnnouncer::new(
        message_service.clone(),
        Arc::clone(&entity_access),
        lexical.clone(),
    );
    let prompt_mentions =
        LexicalPromptMentions::new(lexical.clone(), PgSessionAccess::new(pool.clone()));
    let prompt_context =
        MessagePromptContextAdapter::new(message_service.clone(), Arc::clone(&entity_access));
    let prompt_composer = LexicalAgentPromptComposer::new(
        lexical,
        PrimaryCalendarTimeZones::new(calendar_events::domain::service::CalendarService::new(
            calendar_events::outbound::pg::PgCalendarRepository::new(pool.clone()),
        )),
    );

    // One connection per harness, shared by every session of every agent
    // bound to it. Held here because the gateway puts dialed-in sockets into
    // it and the harness takes sessions out of it. Attach/detach is mirrored
    // to the harnesses table so the settings page can show connection state.
    // Each dial also reports which sessions its runtime still serves, which
    // the harness loads once it exists below.
    let (live_sessions, mut live_session_reports) = tokio::sync::mpsc::unbounded_channel();
    // Macro computers: the fleet operator (when this deployment drives a
    // fleet) and presence that turns macrod connects into lifecycle events.
    let computer_operator = computers::operator(
        &config,
        computer_fleet,
        &pool,
        Arc::new(computers::harness_service(&pool)),
        Arc::new(computers::default_agent::BotDefaultAgents::new(
            bots::domain::service::BotServiceImpl::new(
                PgBotsRepo::new(pool.clone()),
                broker.clone(),
                computers::harness_service(&pool),
            ),
            PgBotsRepo::new(pool.clone()),
            pool.clone(),
        )),
        Arc::clone(&notifications),
    )
    .await?;
    let brains: Arc<dyn anthropic_gateway::brain::BrainAuthenticator> = Arc::new(
        anthropic_gateway::brain::PgBrainAuthenticator::new(pool.clone()),
    );
    // Both brain routes serve only agents with agent teammates on for their
    // creator.
    let brain_rollout = feature_flags
        .clone()
        .map(|flags| {
            anthropic_gateway::brain::BrainRollout::new(
                agent_credentials::rollout::PgAgentCreators::new(pool.clone()),
                flags,
            )
        })
        .unwrap_or_default();
    let speech = Arc::new(speech_gateway::SpeechGateway::new(
        brains.clone(),
        brain_rollout.clone(),
        admission.clone(),
        recorder.clone(),
        speech_gateway::LiveKitKeys {
            api_key: config.livekit_api_key.as_ref(),
            api_secret: config.livekit_api_secret.as_ref(),
        },
        speech_gateway::LIVEKIT_INFERENCE_URL,
        speech_gateway::DEEPGRAM_MODELS_URL,
    )?);
    let anthropic_gateway = anthropic_gateway::router(
        anthropic_gateway::GatewayState::new(
            Arc::new(session_repo.clone()),
            PgHarnessRepo::new(pool.clone()),
            admission.clone(),
            recorder.clone(),
            anthropic_gateway::ANTHROPIC_API_URL,
            // Amalgament: this gateway forwards on our own Anthropic key and
            // records usage only afterwards, so no prepaid hold covers it.
            // Prepaid deployments leave it without a key; it then refuses
            // every call as not configured.
            if ai_usage::config::requires_prepaid_financial_scope() {
                ""
            } else {
                config.anthropic_api_key.as_str()
            },
        )?
        .with_brains(brains, brain_rollout),
    );
    // Amalgament: the speech gateway admits a call and meters it only when the
    // socket closes, so no prepaid hold covers it, and the Anthropic gateway
    // (`/anthropic/*`, `/brain/anthropic/*`) forwards first and records usage
    // after. Prepaid deployments serve neither (`egress_model_gateways`), so a
    // key added later cannot bring an unmetered model route back.
    let anthropic_gateway = egress_model_gateways(
        anthropic_gateway,
        speech_gateway::router(speech.clone()),
        ai_usage::config::requires_prepaid_financial_scope(),
    );
    let computer_tasks = tokio_util::task::TaskTracker::new();
    let sign_in_ahead = Arc::new(std::sync::OnceLock::new());
    let runtimes = RuntimeRegistry::with_presence(
        Arc::new(computers::ComputerPresence::new(
            Arc::new(PgHarnessPresence::new(pool.clone(), replica)),
            computer_operator.clone(),
            pool.clone(),
            Arc::clone(&sign_in_ahead),
            computer_tasks.clone(),
        )),
        live_sessions,
    );
    let harnessd: computers::HostedHarnessd = computers::harnessd::Harnessd::new(
        match &computer_operator {
            Some(operator) => Arc::new(computers::FleetTransport::new(Arc::clone(operator))),
            None => Arc::new(computers::harnessd::NoFleet),
        },
        Arc::new(computers::harnessd::PgComputerLocks::new(&pool)),
        Arc::new(computers::harness_service(&pool)),
    );
    if let Some(operator) = &computer_operator {
        // Only fails if set twice, which this one startup never does.
        let _ = sign_in_ahead.set(Arc::new(computers::sign_in_ahead::SignInAhead {
            harnessd: harnessd.clone(),
            operator: Arc::clone(operator),
        }));
        computers::spawn_loops(
            Arc::clone(operator),
            computers::ClaudeSignInWatch {
                sign_ins: hosted_runtimes::outbound::pg_sign_ins::PgClaudeSignIns::new(
                    pool.clone(),
                ),
                notices: computers::claude_expiry::IngressClaudeSignInNotices::new(
                    Arc::clone(&notifications),
                    teams::outbound::team_repo::TeamRepositoryImpl::new(pool.clone()),
                ),
                harnessd: harnessd.clone(),
            },
            &computer_tasks,
            service_shutdown.clone(),
        );
    }
    let presence_runtimes = Arc::clone(&runtimes);
    // Read once, here, rather than at every session this deployment opens: a
    // URL that names no repository is a misconfiguration of the deployment,
    // and refusing it at startup is the difference between one loud failure
    // and every session failing to open.
    let repo_url = config
        .harness_repo_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(|url| {
            SessionRepository::parse(url).with_context(|| {
                format!("HARNESS_REPO_URL does not name a github repository: {url}")
            })
        })
        .transpose()?;
    let defaults = HarnessDefaults::new(SessionDefaults {
        bot_id,
        model: config.harness_model.clone(),
        harness: config.harness_slug.clone(),
        // Not read for the sandboxed coder, which chooses its own source.
        repo_url: repo_url.clone(),
    })
    .with_bot(
        inmem_bot,
        SessionDefaults {
            bot_id: inmem_bot,
            model: config.inmem_model.clone(),
            harness: config.inmem_harness_slug.clone(),
            // Stamped but unused: the in-process agent has no
            // workspace to clone anything into.
            repo_url: repo_url.clone(),
        },
    )
    .with_bot(
        bot_id::CURSOR_BOT_ID,
        SessionDefaults {
            bot_id: bot_id::CURSOR_BOT_ID,
            model: config.harness_model.clone(),
            harness: "cursor".into(),
            repo_url,
        },
    )
    .with_bot(
        bot_id::CODEX_BOT_ID,
        SessionDefaults {
            bot_id: bot_id::CODEX_BOT_ID,
            model: String::new(),
            harness: "codex-cloud".into(),
            // A Codex cloud session works in whatever repository its cloud
            // environment holds, and records it on the row once that
            // environment resolves. Nothing to seed it with here, and this
            // deployment's own repository would be the wrong guess.
            repo_url: None,
        },
    )
    // Sessions nothing names a bot for (the create menu's) run in-process;
    // explicitly selected coding agents keep their configured runtimes.
    .with_managed_bot(inmem_bot);

    // The open path authorizes explicit repositories against the same listing
    // the repository route below serves, so what the app offers is exactly
    // what a session may select.
    let open_repositories = Arc::clone(&reachable_repositories);
    // Kept back from the move below so the drain announcement has something
    // to speak through: it is the same service instance the harness routes
    // commands with, and a clone shares its replica identity.
    let draining_sessions = sessions.clone();
    // Reviews announce each save in their session's log.
    let review_log = sessions.clone();
    let conversation_turns = Arc::new(
        agent_harness::outbound::conversation_turns::PgConversationTurnStore::new(pool.clone()),
    );
    let conversations_service = Arc::new(
        agent_harness::domain::conversations::AgentConversationsService::new(
            PgChannelsRepo::new(pool.clone()),
            bots::domain::service::BotServiceImpl::new(
                PgBotsRepo::new(pool.clone()),
                macro_event_broker::NoopMacroEventBroker,
                computers::harness_service(&pool),
            ),
            PgBotsRepo::new(pool.clone()),
            session_repo.clone(),
        )
        .with_turns(conversation_turns.clone()),
    );
    let session_actors = sessions.clone();
    let harness = Arc::new(
        AgentHarnessService::new(
            Some(conversations_service.clone()),
            sessions,
            containers,
            announcer,
            HarnessKeyedConnections::new(
                PgHarnessBindings::new(pool.clone()),
                Arc::clone(&runtimes),
            ),
            prompt_context,
            prompt_composer,
            EgressProvisioner::new(
                Arc::clone(&mcp_connections),
                Arc::clone(&mcp_servers),
                egress_base_url,
            )
            .with_external_base_url(config.external_egress_base_url.clone())
            .with_shared_servers(server_sharing.clone())
            // A remote sandbox gets the public egress site, which must be
            // https; unset or anything else refuses its open.
            .with_managed_sandbox_base_url(
                remote_sandboxes
                    .then(|| config.external_egress_base_url.clone().unwrap_or_default()),
            )
            // A sandboxed coder reaches connected apps through the connection
            // tools its direct `macro` server finds with SearchTools (direct
            // where a Deno runtime is configured, as the egress's compact
            // catalog is), instead of carrying every app's full tool listing
            // in its prompt; its custom and shared servers stay its own.
            .with_managed_sandbox_apps_through_connections(config.deno_binary.is_some()),
            RedisCommandForwarder::new(redis.clone()),
            PgPermissionPolicySource::new(PgBotsRepo::new(pool.clone())),
            PgCodingAgentSource::new(PgBotsRepo::new(pool.clone())),
            defaults,
            // A turn that ends, stops, or is deleted leaves no one waiting on
            // its held tool calls.
            ReleaseHeldCallsOnTurnEnd::new(
                Arc::clone(&lifecycle_publisher),
                Arc::clone(&tool_approvals),
            ),
            pending_commands,
            prompt_mentions,
            // Finished / asking / mentioned reach people through the same
            // notification ingress channel messages use.
            IngressAgentSessionNotifier::new(Arc::clone(&notifications)),
        )
        .with_external_replies(Arc::new(
            agent_harness::outbound::external_replies::PgExternalReplyStore::new(pool.clone()),
        ))
        .with_notifications(Arc::new(
            agent_session::outbound::notifications::PgNotificationStore(pool.clone()),
        ))
        .with_conversation_turns(conversation_turns)
        .with_worker_idle_timeout(config.agent_session_idle_timeout()?)
        // Kill switch for retrying idle releases that kept their session.
        .with_idle_release_flags(feature_flags.clone())
        .with_admission(admission.clone())
        .with_agent_keys(agent_keys)
        .with_repositories(open_repositories)
        // Everyone may use the sandboxed coder only where a sandbox provider
        // runs for it; elsewhere it stays staff-only, as before.
        .with_sandboxed_coder_open(sandboxed_coder_offered)
        // A sandboxed coder opens on its owner's team's code project, only
        // where code projects are on.
        .with_code_project_workspaces(code_projects.as_ref().map(|_| {
            Arc::clone(&code_project_sources)
                as Arc<dyn agent_harness::domain::ports::CodeProjectWorkspaces>
        }))
        .with_warm_sessions(Arc::new(session_repo.clone()), tool_catalog),
    );
    let reviews = agent_code_mode::domain::reviews::ReviewService::new(
        Arc::new(agent_code_mode::outbound::reviews::PgReviewStore(
            pool.clone(),
            Arc::new(agent_session::outbound::notifications::PgNotificationStore(
                pool.clone(),
            )),
        )),
        Arc::new(agent_code_mode::outbound::postgres::PgExecutionStore::new(
            pool.clone(),
        )),
        Arc::new(code_mode::reviews::Actions {
            sessions: session_repo.clone(),
            log: review_log,
            harness: harness.clone(),
            context: tool_context.clone(),
            tools: ai_tools::code_mode_tools(),
        }),
    );
    reviews_cell
        .set(reviews.clone())
        .map_err(|_| anyhow::anyhow!("Review service was initialized twice"))?;
    let reattaching = Arc::clone(&harness);
    tokio::spawn(async move {
        while let Some(live) = live_session_reports.recv().await {
            let harness = Arc::clone(&reattaching);
            tokio::spawn(async move {
                harness
                    .reattach_live_sessions(live.harness, live.acp_sessions, live.span)
                    .await;
            });
        }
    });
    let warm_cleanup = Arc::clone(&harness);
    let session_visibility_repo = session_repo.clone();
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            ticks.tick().await;
            warm_cleanup.reap_warm_sessions().await;
            if let Err(error) = session_list_policy
                .reconcile(&session_visibility_repo)
                .await
            {
                tracing::warn!(?error, "could not reconcile agent DM session visibility");
            }
        }
    });
    let model_probe_timeout = std::time::Duration::from_secs(10);
    let macrod_models =
        MacrodModels::new(Arc::clone(&runtimes), redis.clone(), model_probe_timeout);

    // Capture only the session's linked GitHub pull request, for every harness.
    let changes_extractor = PullRequestChanges::new(GithubPullRequestChangesetStore::new(
        GithubPullRequestDiffClient::new(InstallationTokenService::new(
            InstallationTokenConfig {
                client_id: config.github_sync_app_client_id.clone(),
                private_key_pem: config.github_sync_app_pem_secret_key.as_ref().to_owned(),
            },
            PgGithubSyncRepo::new(pool.clone()),
            GithubSyncClientImpl::default(),
        )),
        PgGithubPullRequestRepo::new(pool.clone()),
        S3GithubPullRequestPatchStore::new(
            macro_aws_config::s3_client().await,
            config.github_pull_request_patch_bucket.clone(),
        ),
    ));
    let changes = AgentChangesService::new(
        session_repo.clone(),
        changes_extractor,
        PgChangesetRepo::new(pool.clone()),
        S3ChangesetBlobStore::new(
            macro_aws_config::s3_client().await,
            config.agent_session_changes_bucket.clone(),
        ),
        ConnectionGatewayAgentSessionRealtime::new(
            connection_gateway.clone(),
            session_repo.clone(),
        ),
    );

    // Close the loop: turn ends observed by the session actors drain the
    // harness's prompt queue and capture what the turn changed, and a
    // runtime closed on purpose archives its session when its owner opted in.
    let auto_archive_tasks = tokio_util::task::TaskTracker::new();
    // While a turn runs tool calls, Nemotron words them as one live status
    // line for the session's viewers, throttled per turn.
    let activity_summary_tasks = tokio_util::task::TaskTracker::new();
    let activity_summaries = agent_session::domain::activity_summary::ActivitySummaries::new(
        session_repo.clone(),
        ConnectionGatewayAgentSessionRealtime::new(
            connection_gateway.clone(),
            session_audience.clone(),
        ),
        agent_session::outbound::activity_summarizer::ModelActivitySummarizer::new(
            recorder.clone(),
        ),
        admission.clone(),
        feature_flags.clone(),
        activity_summary_tasks.clone(),
        service_shutdown.child_token(),
    );
    turn_observer.bind((
        harness.clone(),
        (
            CaptureOnTurnEnd::new(changes.clone()),
            (
                agent_harness::domain::runtime_closed::ArchiveOnRuntimeClosed::new(
                    runtime_close_archive,
                    auto_archive_tasks.clone(),
                ),
                activity_summaries,
            ),
        ),
    ));
    held_tool_calls.bind(harness.clone());
    let runtime_command_models = macrod_models.clone();
    let runtime_command_redis = redis.clone();
    let runtime_command_harness = harness.clone();
    let runtime_command_runtimes = Arc::clone(&runtimes);
    let (runtime_commands_ready, mut runtime_commands_readiness) =
        tokio::sync::watch::channel(false);
    let runtime_commands = tokio::spawn(async move {
        let result = Retry::start(
            FixedInterval::new(std::time::Duration::from_secs(1))
                .take(RUNTIME_COMMAND_CONSUMER_ATTEMPTS - 1),
            || {
                runtime_commands_ready.send_replace(false);
                consume_runtime_commands(
                    runtime_command_redis.clone(),
                    replica,
                    {
                        let runtimes = Arc::clone(&runtime_command_runtimes);
                        Arc::new(move |harness| runtimes.is_connected(harness))
                    },
                    runtime_command_harness.clone(),
                    runtime_commands_ready.clone(),
                    runtime_command_models.clone(),
                )
            },
        )
        .await;
        if let Err(error) = result {
            tracing::error!(
                error = ?error,
                "runtime command Redis consumer stopped after five attempts"
            );
        }
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        runtime_commands_readiness.wait_for(|ready| *ready),
    )
    .await
    .context("timed out subscribing to the runtime command bus")?
    .context("runtime command bus stopped before subscribing")?;

    // The complete session API is served from this process because it owns the
    // live sessions. Spawned rather than awaited: the Kafka loop below owns the
    // main task, and both run until shutdown.
    let authorization_service = MacroAuthorizationServiceImpl::new(
        MacroAuthJwtValidator::new(
            JwtValidationArgs::new_with_secret_manager(config.environment, &secrets).await?,
        ),
        InternalAuthConfig {
            api_key: config.internal_api_key.clone(),
            default_user_id: None,
        },
        PgBotAuthorizer::new(PgBotAuthorizationRepo::new(pool.clone())),
        PgUserApiKeyAuthorizer::new(PgUserApiKeyAuthorizationRepo::new(pool.clone())),
    )
    .with_harness_authorizer(PgHarnessAuthorizer::new(PgHarnessAuthorizationRepo::new(
        pool.clone(),
    )));
    let capabilities = agent_harness::inbound::capability_discovery::agent_capabilities_router(
        agent_harness::inbound::capability_discovery::AgentCapabilitiesRouterState::new(
            Arc::new(
                agent_harness::domain::capability_discovery::AgentCapabilitiesServiceImpl::new(
                    VisibleHarnessAccess::new(computers::harness_service(&pool)),
                    InMemoryModels::new(
                        Some(Arc::clone(&inmem_model_engine)),
                        config.inmem_model.clone(),
                        Arc::clone(&inmem_model_access),
                    ),
                    CursorModels::new(cursor_keys.clone(), cursor_api_base_url()),
                    macrod_models.clone(),
                    model_probe_timeout,
                ),
            ),
            MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
        ),
    );
    let model_service = Arc::new(AgentModelsServiceImpl::new(
        VisibleHarnessAccess::new(computers::harness_service(&pool)),
        InMemoryModels::new(
            Some(inmem_model_engine),
            config.inmem_model.clone(),
            inmem_model_access,
        ),
        CursorModels::new(cursor_keys, cursor_api_base_url()),
        macrod_models,
        PgKnownModels::new(pool.clone()),
        model_probe_timeout,
    ));
    let model_state = AgentModelsRouterState::new(
        model_service,
        MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
    );
    let read_state = AgentSessionRouterState::new(
        AgentSessionServiceImpl::new(
            session_repo.clone(),
            FoldedMessageService::new(session_repo.clone()),
            WorkRegistrationRealtime::new(
                ConnectionGatewayAgentSessionRealtime::new(
                    connection_gateway.clone(),
                    session_audience.clone(),
                ),
                session_repo.clone(),
                work_registration_signal.clone(),
                work_registration_tasks.clone(),
            ),
            NoOpAgentSessionNameGenerator,
            Arc::new(NoOpTurnObserver),
            lifecycle_publisher,
            ReplicaId::mint(),
        )
        .with_view_access(Arc::new(
            agent_session::domain::audience::EntityAccessSessionView::new((*entity_access).clone()),
        )),
        entity_access.clone(),
        MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
    );
    let changes_state = AgentChangesRouterState::new(
        changes,
        entity_access.clone(),
        MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
    );
    let control_state = AgentSessionControlState::new(
        harness.clone(),
        entity_access.clone(),
        MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
    );
    let bots_directory = Arc::new(PgBotDirectory::new(
        PgBotsRepo::new(pool.clone()),
        computers::harness_service(&pool),
    ));
    let create_state = CreateSessionState::new(
        harness.clone(),
        bots_directory.clone(),
        Arc::new(
            external_session_requests::BrokerExternalSessionRequests::new(
                broker.clone(),
                session_repo.clone(),
                PgHarnessRepo::new(pool.clone()),
            ),
        ),
        harness.clone(),
        MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
        non_user_owners,
    );
    let routine_sessions = routine_sessions::router(
        (*bots_directory).clone(),
        (*harness).clone(),
        draining_sessions.clone(),
        external_session_requests::BrokerExternalSessionRequests::new(
            broker.clone(),
            session_repo.clone(),
            PgHarnessRepo::new(pool.clone()),
        ),
        PgConnectionRepo::new(pool.clone()),
        MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
    );
    let coding_agents = coding_agents::router(
        coding_agents::AvailableCodingAgents::new(
            bots::domain::service::BotServiceImpl::new(
                PgBotsRepo::new(pool.clone()),
                broker.clone(),
                computers::harness_service(&pool),
            ),
            PgHarnessRepo::new(pool.clone()),
            pool.clone(),
            codex_connections,
        )
        .with_sandboxed_coder(sandboxed_coder_offered.then(|| config.harness_slug.clone())),
        agent_session::domain::routines::RoutineSessionsService::new(
            (*bots_directory).clone(),
            (*harness).clone(),
            external_session_requests::BrokerExternalSessionRequests::new(
                broker.clone(),
                session_repo.clone(),
                PgHarnessRepo::new(pool.clone()),
            ),
            draining_sessions.clone(),
            (*harness).clone(),
            routine_sessions::PipedreamConnectedApps(PgConnectionRepo::new(pool.clone())),
        ),
        session_repo.clone(),
        MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
    );
    let computer_claude = computers::claude::router(
        harnessd.clone(),
        Arc::new(computers::harness_service(&pool)),
        MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
        feature_flags
            .clone()
            .map(hosted_runtimes::domain::rollout::ComputerRollout::new)
            .unwrap_or_default(),
        hosted_runtimes::domain::models::FleetAttachment::from_operator_present(
            computer_operator.is_some(),
        ),
        &computer_tasks,
    );
    let voices = voice_gateway::router(voice_gateway::VoiceState {
        voices: Arc::new(team_agents::domain::voice::Voices::new(
            speech_gateway::VoiceCatalog(speech),
            feature_flags.clone(),
        )),
        access: entity_access.clone(),
        authorization: MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
    });
    // Amalgament: voice sample synthesis admits, calls LiveKit, then records
    // usage, with no prepaid reservation, so prepaid deployments do not serve
    // the voice routes either (the speech websocket routes are already off).
    let voices = unless_prepaid(voices, ai_usage::config::requires_prepaid_financial_scope());
    let gateway_state = RuntimeGatewayState::new(
        runtimes,
        MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
    );
    // Served to the app by `POST /agent-mode-choice` for the composer's Auto mode.
    let mode_classifier = system_one::classifier(recorder.clone())?;
    // Auto mode is limited to users with `enable-composer-auto-mode`.
    let mode_flags = config
        .posthog_api_key
        .value()
        .map(|key| {
            feature_flags::outbound::posthog::PostHogFeatureFlags::new(
                config.posthog_host.value().unwrap_or(DEFAULT_POSTHOG_HOST),
                key.to_owned(),
                std::time::Duration::from_secs(3),
                config.environment,
            )
        })
        .transpose()
        .map_err(|error| anyhow::anyhow!("invalid feature flag configuration: {error}"))?;
    let mode_choice = agent_harness::inbound::mode_choice::agent_mode_choice_router(
        agent_harness::inbound::mode_choice::AgentModeChoiceRouterState::new(
            Arc::new(
                agent_harness::domain::mode_choice::ModeChoiceServiceImpl::new(
                    mode_classifier,
                    mode_flags,
                    admission.clone(),
                ),
            ),
            MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
        ),
    );
    // Served to the app by `GET /agent-repositories`; see `open_repositories`.
    let repositories_state = AgentRepositoriesRouterState::new(
        reachable_repositories,
        repository_branches,
        MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
    );
    let http_runtime_commands_readiness = runtime_commands_readiness.clone();
    let http_port = config.port;
    let pull_requests =
        agent_session::inbound::axum_router::pull_requests::agent_session_pull_request_router(
            AgentSessionRouterState::new(
                agent_session::domain::pull_request_links::SessionPullRequestLinkService::new(
                    session_repo.clone(),
                    Arc::new(
                        agent_session::domain::audience::EntityAccessSessionView::new(
                            (*entity_access).clone(),
                        ),
                    ),
                ),
                entity_access.clone(),
                MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
            ),
        );
    let session_task_links = agent_session::inbound::axum_router::task::agent_session_task_router(
        AgentSessionRouterState::new(
            session_tasks,
            entity_access.clone(),
            MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
        ),
    );
    let updates = agent_session::inbound::axum_router::updates::agent_session_updates_router(
        AgentSessionRouterState::new(
            session_repo.clone(),
            entity_access.clone(),
            MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
        ),
    );
    let auto_archive = agent_session::inbound::axum_router::auto_archive::agent_auto_archive_router(
        AgentSessionRouterState::new(
            auto_archive_settings,
            entity_access.clone(),
            MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
        ),
    );
    let held_action_routes = public_mcp::held_deletes::held_action_router(
        Arc::clone(&held_outward) as Arc<dyn public_mcp::held_deletes::HeldDecisions>,
        MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
    );
    let ask_first = agent_session::inbound::axum_router::ask_first::agent_ask_first_router(
        AgentSessionRouterState::new(
            session_repo.clone(),
            entity_access.clone(),
            MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
        ),
    );
    let work_registrations_service = WorkRegistrationService::new(
        session_repo.clone(),
        Arc::new(
            agent_session::domain::audience::EntityAccessSessionView::new((*entity_access).clone()),
        ),
        work_registration_signal.clone(),
    );
    let work_registrations =
        agent_session::inbound::axum_router::work_registration::work_registration_router(
            AgentSessionRouterState::new(
                work_registrations_service.clone(),
                entity_access.clone(),
                MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
            ),
        );
    let code_executions = agent_code_mode::inbound::axum_router::code_execution_router(
        agent_code_mode::inbound::axum_router::CodeExecutionRouterState::new(
            code_mode,
            reviews,
            connected_apps,
            ui_commands,
            entity_access.clone(),
            MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
        ),
    );
    let sharing = agent_session::inbound::axum_router::sharing::agent_session_sharing_router(
        AgentSessionRouterState::new(
            agent_session::domain::sharing::SessionSharingService::new(session_repo.clone()),
            entity_access.clone(),
            MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
        ),
    );
    let conversations = agent_harness::inbound::conversations::agent_conversation_router(
        agent_harness::inbound::conversations::AgentConversationRouterState::new(
            conversations_service,
            MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
        ),
    );
    let tool_approval_answers = tool_approvals_router(ToolApprovalsRouterState::new(
        tool_approvals,
        entity_access.clone(),
        MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
    ));
    let notification_service = Arc::new(agent_session::domain::notifications::NotificationService(
        Arc::new(agent_session::outbound::notifications::PgNotificationStore(
            pool.clone(),
        )),
    ));
    let app_connections = agent_harness::inbound::app_connections::app_connections_router(
        agent_harness::inbound::app_connections::AppConnectionsRouterState::new(
            Arc::new(
                agent_harness::domain::app_connections::AppConnectedContinuation::new(
                    Arc::new(session_repo.clone()),
                    Arc::new(
                        agent_harness::outbound::connected_apps::PipedreamConnectedApps::new(
                            Arc::clone(&mcp_connections),
                            Arc::new(mcp_select::NativeOverlayConnections::new(Some(Arc::clone(
                                &mcp_servers,
                            )))),
                        ),
                    ),
                    Arc::clone(&notification_service),
                ),
            ),
            entity_access.clone(),
            MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
        ),
    );
    let notification_ingress = agent_session::inbound::notifications::notification_router(
        agent_session::inbound::notifications::NotificationRouterState {
            authorization: MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
            service: notification_service,
        },
    );
    let unsubscribe_router = crm::inbound::unsubscribe_router::unsubscribe_router(Arc::new(
        crm::outbound::dnd::PgDndRepo::new(pool.clone()),
    ));
    let workers_router = workers
        .as_ref()
        .map(|workers| {
            workers.router(MacroAuthorizationState::new(Arc::new(
                authorization_service.clone(),
            )))
        })
        .unwrap_or_default();
    let code_projects_router = code_projects
        .map(|service| {
            code_projects::inbound::axum_router::mounted_projects_router(
                code_projects::inbound::axum_router::ProjectRouterState::new(
                    service,
                    tool_context.code_projects_tool_context.access.clone(),
                    MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
                ),
            )
        })
        .unwrap_or_default();
    let correlation = agent_correlation::inbound::CorrelationState::new(
        pool.clone(),
        JwtValidationArgs::new_with_secret_manager(config.environment, &secrets).await?,
    );
    let agent_activity = agent_session::inbound::axum_router::activity::router(
        agent_session::inbound::axum_router::activity::AgentActivityState::new(
            activity::outbound::pg_activity_repo::PgActivityRepo::new(pool.clone()),
            entity_access.clone(),
            MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
        ),
    );
    let agent_git_tasks = tokio_util::task::TaskTracker::new();
    let agent_git_router = agent_git::router(
        agent_git::AgentGitSettings {
            repo_storage_root: &config.repo_storage_root,
            max_repo_size_bytes: config.max_repo_size_bytes,
            pushes_per_minute: config.pushes_per_minute,
        },
        pool.clone(),
        MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
        agent_git_tasks.clone(),
        feature_flags.clone(),
    )
    .await?;
    let http_shutdown = service_shutdown.clone();
    let http = tokio::spawn(async move {
        if let Err(error) = api::setup_and_serve(
            api::ApiStates::new(
                read_state,
                control_state,
                create_state,
                gateway_state,
                model_state,
                repositories_state,
                changes_state,
            )
            .with_agent_correlation(correlation)
            .with_activity(agent_activity)
            .with_sharing(sharing)
            .with_routine_sessions(routine_sessions)
            .with_conversations(conversations)
            .with_coding_agents(coding_agents)
            .with_claude_access(computer_claude)
            .with_capabilities(capabilities)
            .with_voices(voices)
            .with_mode_choice(mode_choice)
            .with_pull_requests(pull_requests)
            .with_session_tasks(session_task_links)
            .with_updates(updates)
            .with_auto_archive(auto_archive.merge(ask_first).merge(held_action_routes))
            .with_work_registrations(work_registrations)
            .with_tool_approvals(tool_approval_answers)
            .with_app_connections(app_connections)
            .with_code_executions(code_executions)
            .with_workers(workers_router)
            .with_unsubscribe(unsubscribe_router)
            .with_code_projects(code_projects_router)
            .with_notifications(notification_ingress)
            .with_cognition(cognition_router)
            .with_universal_input(
                universal_input::inbound::axum_router::axum_router(
                    universal_input::inbound::axum_router::UniversalInputRouterState::new(
                        input_service,
                        MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
                    ),
                )
                .merge(
                    universal_input::inbound::axum_router::thread_due_date_router(
                        universal_input::inbound::axum_router::ThreadDueDateRouterState::new(
                            thread_due_dates,
                            MacroAuthorizationState::new(Arc::new(authorization_service.clone())),
                        ),
                    ),
                ),
            )
            .with_scheduling(scheduling_router)
            .with_preview(preview_router)
            .with_agent_git(agent_git_router)
            .with_public_mcp(public_mcp_router)
            .with_listening_signal(http_listening),
            http_runtime_commands_readiness,
            http_port,
            http_shutdown.clone().cancelled_owned(),
        )
        .await
        {
            tracing::error!(error = ?error, "agent harness service http stopped");
            http_shutdown.cancel();
        }
    });

    // The session lease's liveness signal: while this beats, this process's
    // claims are held; when it stops - crash or shutdown - they go stale
    // within REPLICA_STALE_AFTER and any successor can claim. Graceful stops
    // release each claim eagerly in the actor teardown path; this loop is
    // what covers the ungraceful ones.
    let heartbeat_repo = session_repo.clone();
    let heartbeat_readiness = runtime_commands_readiness.clone();
    let heartbeat = tokio::spawn(async move {
        let mut ticker =
            tokio::time::interval(agent_session::domain::ports::REPLICA_HEARTBEAT_INTERVAL);
        loop {
            ticker.tick().await;
            if !*heartbeat_readiness.borrow() {
                continue;
            }
            if let Err(error) = heartbeat_repo.heartbeat(replica, None).await {
                tracing::warn!(error = ?error, %replica, "failed to heartbeat harness replica");
            }
        }
    });

    // Keeps vouching for the runtime connections this process holds, including
    // while it drains: they stay live until their sockets close. When this stops
    // in a crash, the leases lapse and those harnesses read offline.
    let presence_renewal = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(RUNTIME_CONNECTION_RENEW_EVERY);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            presence_runtimes.renew_presence().await;
        }
    });

    // Viewers drop a typing indicator nobody refreshes after a few seconds;
    // every turn running here keeps its agent's indicator alive until it ends.
    let typing_harness = harness.clone();
    let typing_heartbeat = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(3));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            typing_harness.refresh_typing().await;
        }
    });

    let notification_cancel = tokio_util::sync::CancellationToken::new();
    let notification_tasks = tokio_util::task::TaskTracker::new();
    let notification_harness = harness.clone();
    let notification_stop = notification_cancel.clone();
    notification_tasks.spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(2));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                () = notification_stop.cancelled() => break,
                _ = ticker.tick() => {
                    tokio::select! {
                        () = notification_stop.cancelled() => break,
                        result = notification_harness.recover_notifications() => {
                            if let Err(error) = result {
                                tracing::warn!(?error, "durable session event recovery failed");
                            }
                        }
                    }
                }
            }
        }
    });

    let runtime_gauge_cancel = tokio_util::sync::CancellationToken::new();
    let runtime_gauge_tasks = tokio_util::task::TaskTracker::new();
    let gauge_harness = harness.clone();
    runtime_gauges::spawn(
        &runtime_gauge_tasks,
        runtime_gauge_cancel.clone(),
        move || runtime_gauges::RuntimeReadings {
            command_workers: gauge_harness.command_workers(),
            hydrated_sessions: gauge_harness.hydrated_sessions(),
            session_actors: session_actors.active_sessions(),
            inmem_conversations: inmem_manager.conversations(),
            inmem_live_agents: inmem_manager.live_agents(),
        },
    );

    let recovery_harness = harness.clone();
    let dm_recovery = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(10));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            if let Err(error) = recovery_harness.recover_external_replies().await {
                tracing::error!(?error, "failed to reconcile external agent replies");
            }
            if let Err(error) = recovery_harness.recover_conversations().await {
                tracing::error!(
                    ?error,
                    "failed to reconcile durable agent conversation turns"
                );
            }
        }
    });

    // A hard abort cannot emit a disconnect. Reconcile expired leases so
    // viewers stop showing a turn as working without issuing another command.
    let recovery_repo = session_repo.clone();
    let recovery_realtime = WorkRegistrationRealtime::new(
        ConnectionGatewayAgentSessionRealtime::new(
            connection_gateway.clone(),
            session_audience.clone(),
        ),
        session_repo.clone(),
        work_registration_signal.clone(),
        work_registration_tasks.clone(),
    );
    let recovery = tokio::spawn(async move {
        let mut ticker =
            tokio::time::interval(agent_session::domain::ports::REPLICA_HEARTBEAT_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            if let Err(error) = agent_session::domain::recovery::recover_stale_sessions(
                &recovery_repo,
                &recovery_realtime,
                std::num::NonZeroUsize::new(100).expect("nonzero recovery batch"),
            )
            .await
            {
                tracing::warn!(error = ?error, "failed to recover abandoned agent sessions");
            }
        }
    });

    let trigger_classifier = system_one::classifier(recorder.clone())?.map(Arc::new);

    // Keep trigger generation in this deployment while retaining Kafka as the
    // boundary between channel events and harness commands.
    let mut trigger = tokio::spawn(trigger::supervise(
        pool.clone(),
        config.kafka_brokers.as_ref().to_owned(),
        config.internal_api_key.clone(),
        config.document_storage_service_auth_key.clone(),
        trigger::TriggerServices {
            classifier: trigger_classifier,
            recorder,
            admission,
            messages: message_service,
        },
    ));

    let work_registration_sweep = work_registrations_service.clone();
    let work_registration_sweep_shutdown = service_shutdown.clone();
    tokio::spawn(async move {
        agent_session::inbound::work_registration_sweep::run_work_registration_sweep(
            &work_registration_sweep,
            agent_session::inbound::work_registration_sweep::WORK_REGISTRATION_SWEEP_INITIAL_DELAY,
            agent_session::inbound::work_registration_sweep::WORK_REGISTRATION_SWEEP_INTERVAL,
            work_registration_sweep_shutdown.cancelled_owned(),
        )
        .await;
    });

    let email_bounces_shutdown = service_shutdown.clone();
    let email_bounces_brokers = config.kafka_brokers.as_ref().to_owned();
    let email_bounces_store = email::outbound::bounce_pg::PgBounceStore::new(pool.clone());
    tokio::spawn(async move {
        // Bounce handling is best effort: a stopped consumer is logged and
        // leaves the rest of the service running.
        if let Err(error) = email_bounces::run(
            &email_bounces_brokers,
            email_bounces_store,
            email_bounces_shutdown,
        )
        .await
        {
            tracing::error!(error = ?error, "email bounce consumer stopped");
        }
    });

    let pull_request_work_registrations = work_registrations_service;
    let pull_request_archive_shutdown = service_shutdown.clone();
    let pull_request_archive_brokers = config.kafka_brokers.as_ref().to_owned();
    tokio::spawn(async move {
        if let Err(error) = pull_request_archive::run(
            &pull_request_archive_brokers,
            &pull_request_archive,
            &pull_request_work_registrations,
            pull_request_archive_shutdown.clone(),
        )
        .await
        {
            tracing::error!(error = ?error, "pull request auto-archive consumer stopped");
            pull_request_archive_shutdown.cancel();
        }
    });

    let egress_port = config.egress_port;
    let egress_shutdown = service_shutdown.clone();
    let egress_http = tokio::spawn(async move {
        if let Err(error) = api::serve_egress(
            egress,
            internal_mcp,
            anthropic_gateway,
            egress_port,
            egress_shutdown.clone().cancelled_owned(),
        )
        .await
        {
            tracing::error!(error = ?error, "agent harness service egress stopped");
            egress_shutdown.cancel();
        }
    });

    // The consumer: every agent-session event, filtered to our bot.
    let consumer =
        KafkaEventConsumer::<AgentHarnessConsumerGroup>::from_env(config.kafka_brokers.as_ref())?;
    let consumer = KafkaConsumerAdapter::<AgentHarnessConsumerGroup, ()>::new(consumer)
        .subscribe::<DeclaredMacroEvent>()
        .map_err(|error| {
            anyhow::anyhow!("failed to subscribe to agent session events: {error:?}")
        })?;
    let consumer = HarnessConsumer::new(consumer);

    tracing::info!(
        topics = ?DeclaredMacroEvent::topics(),
        group = AgentHarnessConsumerGroup::GROUP_NAME,
        %bot_id,
        environment = %config.environment,
        "agent harness service listening"
    );

    let mut shutdown = std::pin::pin!(shutdown_signal());
    let mut tasks = tokio::task::JoinSet::new();
    let mut run_error = None;
    loop {
        tokio::select! {
            () = service_shutdown.cancelled() => {
                run_error = Some(anyhow::anyhow!("agent listener stopped unexpectedly"));
                break;
            }
            () = &mut shutdown => {
                tracing::info!("agent harness service shutting down");
                // SIGTERM lands minutes before the process actually stops:
                // ECS keeps the task draining while its heartbeat stays
                // fresh, so peers go on resolving it as a session's live
                // manager and forwarding it commands it will not live to
                // finish - which is how a prompt reaches the harness, gets a
                // 200, and is never seen again. Said here, before any
                // teardown, so the work that follows goes to a replica that
                // is staying.
                match draining_sessions.begin_draining().await {
                    Ok(()) => tracing::info!(%replica, "harness replica is draining"),
                    Err(error) => tracing::error!(
                        error = ?error,
                        %replica,
                        "failed to publish the harness replica drain",
                    ),
                }
                break;
            }
            result = &mut trigger => {
                run_error = Some(match result {
                    Ok(()) => anyhow::anyhow!("agent trigger stopped unexpectedly"),
                    Err(error) => anyhow::anyhow!("agent trigger task failed: {error}"),
                });
                break;
            }
            result = consumer.recv() => {
                let message = match result {
                    Ok(message) => message,
                    Err(error) => {
                        tracing::error!(error = ?error, "failed to receive agent session event");
                        continue;
                    }
                };
                let span = consumer_span(message.inner(), AgentHarnessConsumerGroup::GROUP_NAME);
                let processing = async {
                    let kafka_message = message.inner();
                    let event = match message.decode_payload() {
                        Ok(DeclaredMacroEvent::AgentSessionMacroEvent(event)) => event,
                        Err(error) => {
                            record_span_error(&tracing::Span::current(), &error);
                            tracing::error!(
                                error = ?error,
                                partition = kafka_message.partition(),
                                offset = kafka_message.offset(),
                                "dropping undecodable agent session event"
                            );
                            commit_message(&consumer, kafka_message)?;
                            return Ok::<_, anyhow::Error>(None);
                        }
                    };
                    tracing::Span::current()
                        .record("macro.event.id", tracing::field::display(event.event().event_id));

                    let trigger_event = event.event().event.clone();
                    let runtime = match agent_trigger_bot_id(&trigger_event) {
                        Some(bot_id) => runtime_directory.runtime_for(bot_id).await?,
                        None => None,
                    };
                    let routed = match route_agent_trigger(trigger_event, runtime, &static_file_links) {
                        Ok(routed) => routed,
                        Err(skipped) => {
                            // Info, not debug: a skip is the last visible trace
                            // of a mention this deployment chose not to serve,
                            // and debugging "the bot did not answer" starts here.
                            tracing::info!(?skipped, "skipped an agent session event");
                            commit_message(&consumer, kafka_message)?;
                            return Ok(None);
                        }
                    };

                    let pending = match routed {
                        RoutedTrigger::Command(session_id, command) => {
                            let (session_id, command) = if let HarnessCommand::ConversationMessage(open) = command {
                                let admitted = {
                                    let (harness, open) = (&harness, &open);
                                    conversation_admission::journal(
                                        conversation_admission::ADMISSION_RETRIES,
                                        move || harness.admit_conversation_message(session_id, open.clone()),
                                    )
                                    .await
                                };
                                let admitted = match admitted {
                                    Ok(admitted) => admitted,
                                    Err(error) => {
                                        // Not returned: ending the consumer would stop every
                                        // session this replica runs, and holding the event
                                        // would hold every event behind it. A message the
                                        // journal did record is still run by recovery.
                                        record_span_error(&tracing::Span::current(), &error);
                                        tracing::error!(error = ?error, %session_id, "acknowledging a conversation message the journal could not take");
                                        commit_message(&consumer, kafka_message)?;
                                        return Ok(None);
                                    }
                                };
                                let Some((session_id, open)) = admitted else {
                                    // Its conversation is gone, or its sender may not
                                    // prompt it: every redelivery would be refused too.
                                    tracing::warn!(%session_id, "dropping a conversation message that can no longer be admitted");
                                    commit_message(&consumer, kafka_message)?;
                                    return Ok(None);
                                };
                                (session_id, HarnessCommand::ConversationMessage(open))
                            } else { (session_id, command) };
                            tracing::Span::current()
                                .record("agent.session.id", tracing::field::display(session_id));
                            let event_type = match &command {
                                HarnessCommand::Open(_) => "agent_trigger.new",
                                HarnessCommand::Deliver(_) => "agent_trigger.existing",
                                HarnessCommand::Delete => "agent_trigger.delete",
                                HarnessCommand::ConversationMessage(_) => "agent_trigger.conversation_message",
                                HarnessCommand::SetSandboxSize(_) => {
                                    "agent_trigger.set_sandbox_size"
                                }
                                // Never trigger-borne: queue mutations arrive over
                                // HTTP, and the turn signals and held tool calls are
                                // the harness's own.
                                HarnessCommand::EditQueued { .. }
                                | HarnessCommand::RemoveQueued { .. }
                                | HarnessCommand::SteerQueued { .. }
                                | HarnessCommand::Turn(_)
                                | HarnessCommand::ToolApproval(_)
                                | HarnessCommand::PresentTool { .. }
                                | HarnessCommand::SessionStopped { .. }
                                | HarnessCommand::Reattach
                                | HarnessCommand::DrainNotifications => "agent_trigger.unexpected",
                            };
                            tracing::Span::current().record("macro.event.type", event_type);
                            let execution_span = tracing::info_span!(
                                "harness.execute",
                                agent.session.id = %session_id,
                                agent.command.type = event_type,
                                otel.status_code = tracing::field::Empty,
                                otel.status_description = tracing::field::Empty,
                            );
                            // `execute` admits synchronously, so entering here is
                            // what carries this child context through the queue.
                            let execution = execution_span
                                .in_scope(|| harness.execute(session_id, command));
                            let execution = async move { execution.await.map(drop) };
                            PendingHarnessWork {
                                session_id,
                                span: execution_span,
                                work: Box::pin(execution),
                                description: "executed an agent harness command",
                            }
                        }
                        RoutedTrigger::Announce(session_id, prompt) => {
                            tracing::Span::current()
                                .record("agent.session.id", tracing::field::display(session_id));
                            tracing::Span::current()
                                .record("macro.event.type", "agent_trigger.announce");
                            let execution_span = tracing::info_span!(
                                "harness.announce",
                                agent.session.id = %session_id,
                                otel.status_code = tracing::field::Empty,
                                otel.status_description = tracing::field::Empty,
                            );
                            let harness = harness.clone();
                            PendingHarnessWork {
                                session_id,
                                span: execution_span,
                                work: Box::pin(async move {
                                    harness.announce_external_prompt(session_id, prompt).await
                                }),
                                description: "announced an external prompt",
                            }
                        }
                    };

                    // Conversation messages are journaled before commit and recovered independently
                    // of Kafka. Existing mention traffic keeps its admission policy.
                    commit_message(&consumer, kafka_message)?;
                    Ok(Some(pending))
                }
                .instrument(span.clone())
                .await;

                let pending = match processing {
                    Ok(pending) => pending,
                    Err(error) => {
                        record_span_error(&span, &error);
                        run_error = Some(error);
                        break;
                    }
                };
                if let Some(PendingHarnessWork { session_id, span, work, description }) = pending {
                    tasks.spawn(async move {
                        match work.instrument(span.clone()).await {
                            Ok(()) => tracing::info!(%session_id, description, "agent harness work completed"),
                            Err(error) => {
                                record_span_error(&span, &error);
                                tracing::error!(error = ?error, %session_id, "agent harness work failed");
                            }
                        }
                    });
                }
            }
            Some(result) = tasks.join_next(), if !tasks.is_empty() => {
                if let Err(error) = result {
                    tracing::error!(error = ?error, "agent harness task failed");
                }
            }
        }
    }

    service_shutdown.cancel();
    if let Some(mut worker) = platform_settlement {
        if tokio::time::timeout(std::time::Duration::from_secs(10), &mut worker)
            .await
            .is_err()
        {
            worker.abort();
            tracing::warn!("timed out draining platform AI settlement worker");
        }
    }
    computer_tasks.close();
    computer_tasks.wait().await;
    scheduling_runtime.stop();
    cognition_runtime.stop();
    notification_cancel.cancel();
    notification_tasks.close();
    notification_tasks.wait().await;
    pricing_cancel.cancel();
    pricing_tasks.close();
    pricing_tasks.wait().await;
    runtime_gauge_cancel.cancel();
    runtime_gauge_tasks.close();
    runtime_gauge_tasks.wait().await;
    content_cancel.cancel();
    content_tasks.close();
    content_tasks.wait().await;
    auto_archive_tasks.close();
    auto_archive_tasks.wait().await;
    activity_summary_tasks.close();
    activity_summary_tasks.wait().await;
    work_registration_tasks.close();
    work_registration_tasks.wait().await;
    // Last, so events from the shutdown itself are sent.
    analytics_cancel.cancel();
    analytics_tasks.close();
    analytics_tasks.wait().await;
    http.abort();
    if let Err(error) = agent_git::drain(&agent_git_tasks).await {
        tracing::warn!(error = ?error, "agent git processes outlived shutdown");
    }
    trigger.abort();
    egress_http.abort();
    heartbeat.abort();
    presence_renewal.abort();
    dm_recovery.abort();
    typing_heartbeat.abort();
    recovery.abort();
    runtime_commands.abort();
    if let Some((sessions, public, routines, _)) = &code_runner {
        tokio::join!(sessions.shutdown(), public.shutdown(), routines.shutdown());
    }
    let stop_failures = container_shutdown.shutdown_all().await;
    if stop_failures > 0 {
        tracing::error!(stop_failures, "some sandboxes failed to stop");
    }

    while let Some(result) = tasks.join_next().await {
        if let Err(error) = result {
            tracing::error!(error = ?error, "agent harness task failed during shutdown");
        }
    }

    // Running imports stop at their next checkpoint and hand their runs over.
    import_jobs.hand_over().await;

    service_shutdown.cancel();
    cognition_runtime.shutdown().await;
    scheduling_runtime.shutdown().await;
    event_broker_tracker.close();
    if tokio::time::timeout(
        std::time::Duration::from_secs(10),
        event_broker_tracker.wait(),
    )
    .await
    .is_err()
    {
        tracing::warn!("timed out draining in-memory agent event publishes");
    }

    match run_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}
