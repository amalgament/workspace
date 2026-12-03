//! Configuration for the agent harness service, loaded via the standard
//! `macro_config` pattern so it gets a `doppler_config` validation binary.
//!
//! Required env vars are declared here as typed fields. The `doppler_config`
//! binary loads this `Config` from Doppler for both the dev and prod
//! environments, surfacing any missing or mistyped values at CI time.

use anyhow::Context;
use database_env_vars::{DatabaseUrl, RedisUri};
use entity_registry::NonUserOwners;
pub use macro_env::Environment;
use macro_uuid::Uuid;

use secretsmanager_client::{LocalOrRemoteSecret, OptionalLocalOrRemoteSecret};

#[cfg(test)]
mod test;

macro_env_var::env_vars!(
    /// Local static file bucket, read only when using local AWS.
    pub struct StaticStorageBucket;
    /// Comma-separated Kafka bootstrap servers.
    #[derive(Clone)]
    pub struct KafkaBrokers;
    /// PEM private key of the GitHub App installation tokens are minted with.
    pub struct GithubSyncAppPemSecretKey;
    /// RSA key Macro API tokens are signed with - the same one
    /// `authentication_service` signs with. The egress proxy mints
    /// short-lived tokens for session owners inline.
    pub struct MacroApiTokenPrivateSecretKey;
    /// Issuer stamped into minted Macro API tokens; must match what the
    /// validators expect.
    pub struct MacroApiTokenIssuer;
    /// OAuth client ID for the Pipedream API. The same credentials
    /// `agent_harness_service::cognition` uses: the connections a sandbox spends
    /// are the ones the person connected in Macro, in the same rows.
    pub struct PipedreamClientId;
    /// OAuth client secret for the Pipedream API.
    pub struct PipedreamClientSecret;
    /// The Pipedream Connect project ID (`proj_...`).
    pub struct PipedreamProjectId;
    /// AES key the `mcp_servers` rows' OAuth credentials are encrypted with -
    /// the same one `agent_harness_service::cognition` writes them with, so the
    /// custom MCP servers a person added in Macro are the ones the egress
    /// proxy can refresh and stamp for their sandboxes.
    pub struct McpCredentialsKeySecretName;
    /// Dedicated KMS key the public MCP OAuth broker encrypts the upstream
    /// tokens behind its authorization codes with.
    pub struct McpOauthKmsKeyId;
    /// The Composio project API key, as `agent_harness_service::cognition`
    /// reads it: its Secrets Manager name in dev and prod, the key itself
    /// locally. Read only when `CONNECTIONS_PROVIDER` is `composio`.
    pub struct ComposioApiKeySecretName;
    /// The authentication service's own internal key, for settlement,
    /// platform credit admission, funded runs and linked GitHub token
    /// lookups. Required.
    pub struct AuthenticationServiceSecretKey;
    /// LiveKit project key the speech gateway signs inference-only tokens
    /// with.
    pub struct LivekitApiKey;
    /// LiveKit project secret; never leaves the speech gateway.
    pub struct LivekitApiSecret;
);

macro_env_var::maybe_env_vars!(
    /// PostHog project token for feature flags. When unset, they are off.
    /// Server-side capture, routine and integration analytics included, uses
    /// `POSTHOG_CAPTURE_API_KEY` instead (`server_analytics`).
    pub struct PosthogApiKey;
    /// Regional PostHog ingestion origin; defaults to the US origin.
    pub struct PosthogHost;
    /// Which provider holds users' app grants: `pipedream` (the default when
    /// unset) or `composio`. Must match `agent_harness_service::cognition`.
    pub struct ConnectionsProvider;
    /// Macro's customer key for the Macro Connect API. When unset, Connect
    /// is off and every connection goes through Pipedream.
    pub struct ConnectCustomerKey;
    /// Dedicated KMS key for encrypted per-owner Codex OAuth state.
    pub struct CodexOauthKmsKeyId;
    /// Dedicated KMS key custom connection logins are sealed under; unset,
    /// no login is stored or opened.
    pub struct CustomConnectionsKmsKeyId;
    /// Rollout gate for sessions owned by a bot.
    pub struct EnableNonUserOwners;
);

macro_env_var::maybe_env_vars!(
    /// Which sandbox provider to run on: `daytona`, `local` or `agent37`.
    /// Unset keeps the default: local Docker when
    /// `DEV_DANGEROUS_LOCAL_CONTAINERS` is on, Daytona otherwise.
    pub struct SandboxProvider;
    /// The agent37 workspace key. It creates, deletes, runs commands as root
    /// and spends, so it has no `Debug` and is read in one place.
    pub struct Agent37ApiKey;
    /// agent37's control API; defaults to `https://api.agent37.com/v1`.
    pub struct Agent37ApiUrl;
    /// agent37's exec host; defaults to `https://sandbox.agent37.app`.
    pub struct Agent37SandboxUrl;
    /// Address of an instance port, with `{id}` and `{port}`; defaults to
    /// `https://{id}-{port}.agent37.app`.
    pub struct Agent37InstanceUrlTemplate;
    /// The registered agent37 template sandboxes boot, such as
    /// `amalgament-agent@3`.
    pub struct Agent37Template;
    /// agent37 instance type: `default`, `vm` or `performance`. Unset is `vm`.
    pub struct Agent37InstanceType;
    /// agent37 region; unset is `us`.
    pub struct Agent37Region;
    /// Comma separated IPv4 addresses of the harness egress host: the only
    /// places an agent37 sandbox may reach. Literal addresses only, never a
    /// name, because a name on the allow list turns DNS back on inside the
    /// sandbox. Each address must be dedicated to egress with nothing else
    /// listening on it: an address entry opens every port on that address.
    /// Required for agent37; an empty or missing list, or any entry that is
    /// not a public IPv4 address, stops the service from starting.
    pub struct Agent37EgressAddresses;
    /// Tag written on every instance this deployment creates. The sweeper
    /// deletes only instances carrying it. Required for agent37.
    pub struct Agent37Deployment;
    /// agent37's price for one vCPU-minute, in nano-dollars. Unset is the
    /// list price for the instance type.
    pub struct Agent37VcpuMinuteNanos;
    /// agent37's price for one GB-minute of memory, in nano-dollars.
    pub struct Agent37MemoryGbMinuteNanos;
    /// agent37's price for one GB-minute of disk, in nano-dollars.
    pub struct Agent37DiskGbMinuteNanos;
    /// The most orphaned instances one sweep deletes; unset is 20.
    pub struct Agent37SweepMaxDeletes;
    /// Seconds an instance must have existed before a sweep may delete it;
    /// unset is 600.
    pub struct Agent37SweepMinAgeSecs;
    /// Whether stopped agent37 sandboxes idle a day with their work saved, and
    /// stopped runners,
    /// are deleted (`true`, unset) or only alerted on (`false`).
    pub struct Agent37StoppedDiskDelete;
    /// Ready agent37 instances the warm pool keeps running for new coder
    /// sessions; unset is 0. Platform cost, never billed to a customer.
    pub struct Agent37PoolRunning;
    /// Ready agent37 instances the warm pool keeps stopped (disk billing
    /// only); unset is 0. Both pool depths 0 turns the pool off.
    pub struct Agent37PoolStopped;
    /// The registered agent37 template of the opencode runner image
    /// (`crates/agent_harness/runner`). Set, the in-process agent's sessions
    /// whose owner's `ai-runtime` flag is `opencode` run in a runner; unset,
    /// every one runs in process.
    pub struct Agent37RunnerTemplate;
    /// Minutes a runner may sit with no traffic (after its last turn)
    /// before it is stopped, which ends its billed time; 1 to 30, unset 10.
    pub struct Agent37RunnerIdleMinutes;
    /// The shape runners are created at, `2x4` (unset) or `1x1` (vCPU x GB).
    pub struct Agent37RunnerShape;
    /// The most tool calls one in-app chat turn may make before it is
    /// stopped as a runaway; 1 to 1000, unset 40. Every engine.
    pub struct AiTurnMaxToolCalls;
    /// The most times one in-app chat turn may make the same tool call with
    /// the same arguments before it is stopped; 1 to 100, unset 3.
    pub struct AiTurnMaxRepeats;
    /// Whether in-app turns load the owner's skills their request needs:
    /// `on` (unset) or `off`. Where PostHog flags can be read, the owner's
    /// `auto-skills` flag decides within `on`.
    pub struct AiSkillRouting;
    /// Whether in-app turns carry the workspace map: `on` (unset) or `off`.
    /// Where PostHog flags can be read, the owner's `workspace-map` flag
    /// decides within `on`.
    pub struct AiWorkspaceMap;
    /// Seconds a chat turn on an opencode runner may go without any model
    /// or tool progress before it is stopped (waiting on a person's approval
    /// or answer does not count); 60 to 3600, unset 300.
    pub struct OpencodeTurnIdleSecs;
    /// The engine every chat runs on unless listed otherwise: `inmem`
    /// (unset) or `opencode`. Read only when `AGENT37_RUNNER_TEMPLATE` is set.
    pub struct AiRuntimeDefault;
    /// Comma-separated Macro user ids (`macro|<email>`) whose chats run on
    /// opencode whatever the default.
    pub struct AiRuntimeOpencodeOwners;
);

/// The shortest idle timeout a deployment may set; see
/// [`Config::agent_session_idle_timeout`].
pub const MIN_AGENT_SESSION_IDLE_TIMEOUT_SECS: u64 = 30;

/// The Pipedream project environment matching this deployment: production in
/// prd, development everywhere else.
fn default_pipedream_environment() -> String {
    match Environment::new_or_prod() {
        Environment::Production => "production".to_owned(),
        _ => "development".to_owned(),
    }
}

/// The configuration parameters for the agent harness service.
#[derive(macro_config::MacroConfig)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub struct Config {
    /// Optional TypeSafe key; when set every Jev decision runs on TypeSafe
    /// (`crate::system_one`).
    pub typesafe_api_key: jev::outbound::TypesafeApiKey,
    /// Optional Workers AI account for Clairic extraction and, without a
    /// TypeSafe key, every Jev decision on Clef Flash (`crate::system_one`).
    pub cloudflare_account_id: universal_input::outbound::clairic::CloudflareAccountId,
    /// Workers AI token paired with the account ID.
    pub cloudflare_api_token: universal_input::outbound::clairic::CloudflareApiToken,
    /// Shared pool for sessions, chat, integrations, and routine workers.
    #[macro_config_default(30)]
    pub database_max_connections: u32,
    /// FusionAuth API origin used by the public MCP OAuth broker.
    pub fusionauth_base_url: FusionauthBaseUrl,
    /// FusionAuth application used for MCP sign-in.
    pub fusionauth_client_id: FusionauthClientId,
    /// Secret name of the FusionAuth API credential.
    pub fusionauth_api_key_secret_key: FusionauthApiKeySecretKey,
    /// Secret name of the FusionAuth OAuth client credential.
    pub fusionauth_client_secret_key: FusionauthClientSecretKey,
    /// Google OAuth application used by MCP sign-in.
    pub google_client_id: GoogleClientId,
    /// Secret name of the Google OAuth client credential.
    pub google_client_secret_key: GoogleClientSecretKey,
    /// Token served at `/.well-known/openai-apps-challenge`.
    pub openai_domain_verification_token: OpenaiDomainVerificationToken,
    /// Browser-reachable FusionAuth origin, when different from the API.
    pub fusionauth_public_url: FusionauthPublicUrl,
    /// MCP client callback hosts trusted without the consent screen, overriding
    /// the built-in list.
    pub mcp_allowed_redirect_hosts: McpAllowedRedirectHosts,

    /// Charge agent writes over public MCP to the workspace's platform credits
    /// and refuse code runs for connected agents (owner decision 2026-11-06).
    /// Needs the authentication service key; off by default.
    #[macro_config_default(false)]
    pub amalgament_agent_actions: bool,
    /// Meter tool calls sessions make to apps connected through our Composio
    /// or Pipedream account as outside actions (owner decision 2026-11-10).
    /// Needs the authentication service key; off by default.
    #[macro_config_default(false)]
    pub amalgament_outside_actions: bool,
    /// Serve workers (`WORKERS_ENABLED`, `true` or `false`; anything else
    /// fails startup). Off by default and the global switch: off, there are
    /// no `/workers` routes, no worker sandbox or listener, and routines that
    /// pick a worker are refused.
    #[macro_config_default(false)]
    pub workers_enabled: bool,
    /// Custom connections for every member of a team
    /// (`CUSTOM_CONNECTIONS_FOR_ALL`, `true` or `false`; owner decision
    /// 2026-11-28). On, with workers on: any member makes a connection and
    /// manages the ones they made, an owner or admin still confirms what each
    /// may read and change, and the AI lists and calls the confirmed ones for
    /// anyone on the team under the stored login, every change on the
    /// person's card. Off by default: off, only owners and admins make
    /// connections and only workers call them.
    #[macro_config_default(false)]
    pub custom_connections_for_all: bool,
    /// Serve repository-backed code projects. Off by default.
    #[macro_config_default(false)]
    pub code_projects_enabled: bool,
    /// Serve sandboxed coding agents' model calls on the egress listener
    /// (`SANDBOX_MODEL_PROXY_ENABLED`, `true` or `false`). Off by default:
    /// off, `/model/v1/messages` answers 404. On, each call is metered and
    /// charged to the session owner through Vercel AI Gateway, and startup
    /// fails unless prepaid funding and `AI_GATEWAY_API_KEY` are configured.
    #[macro_config_default(false)]
    pub sandbox_model_proxy_enabled: bool,
    /// Artifacts namespace for this environment.
    pub code_projects_namespace: Option<String>,
    /// Cloudflare account that owns the namespace (32 hex characters).
    /// Required when code projects are enabled.
    pub code_projects_account_id: Option<String>,
    /// Account-scoped Artifacts API credential; only the host reads it.
    pub cf_artifacts_token: Option<String>,
    /// Private bare-repository cache root.
    #[macro_config_default(String::from("/var/lib/amalgament/code-cache"))]
    pub code_projects_cache_dir: String,
    /// With outside actions on, refuse a user who has no platform link
    /// instead of letting their calls run unmetered.
    #[macro_config_default(true)]
    pub amalgament_outside_require_link: bool,
    /// Per-person public MCP rate limits; off by default.
    #[macro_config_default(false)]
    pub amalgament_mcp_rate_limits: bool,
    /// Calls a second one person's agents may burst to.
    #[macro_config_default(10)]
    pub amalgament_mcp_burst_per_second: u32,
    /// Calls a day one person's agents may make.
    #[macro_config_default(50000)]
    pub amalgament_mcp_calls_per_day: u64,

    /// Hide agent DM contexts from standalone lists. Enable only after all
    /// replicas use the independent for_warming lifecycle marker.
    #[macro_config_default(false)]
    pub hide_agent_dm_sessions: bool,
    /// Seconds a session's command worker waits for its next command before
    /// it releases the quiet session from memory and exits. Lowered only to
    /// exercise the release end to end.
    #[macro_config_default(900)]
    pub agent_session_idle_timeout_secs: u64,
    /// Backend feature flags, evaluated using the authenticated session owner.
    pub posthog_api_key: PosthogApiKey,
    /// Same regional origin as the frontend's PostHog project.
    pub posthog_host: PosthogHost,
    /// Customer key for Macro Connect; sandboxes reach Connect-held grants
    /// through its MCP gateway.
    pub connect_customer_key: ConnectCustomerKey,
    /// Pinned Deno executable. Unset hosts do not advertise code execution.
    pub deno_binary: Option<String>,
    /// The authentication service's public `/amalgament/mcp/start`. When set,
    /// MCP clients sign in through the Amalgament platform (the account the
    /// workspace uses) instead of FusionAuth's Google IdP, and the broker
    /// redeems the platform's code through the internal authentication
    /// service client (`AUTHENTICATION_SERVICE_SECRET_KEY` required).
    pub mcp_platform_sign_in_url: Option<String>,
    /// Default-off quota admission and prospective usage counting.
    #[macro_config_default(ai_usage::AiUsageEnforcement::Disabled)]
    pub enable_ai_usage_enforcement: ai_usage::AiUsageEnforcement,
    /// Default-off settlement of usage past allowances. When enabled, counted
    /// usage recorded here asks the authentication service to settle; that
    /// service's own policy decides whether it does.
    #[macro_config_default(ai_billing::AiUsageBilling::Disabled)]
    pub enable_ai_usage_billing: ai_billing::AiUsageBilling,
    /// Required authentication service key or deployed Secrets Manager name.
    pub authentication_service_secret_key: LocalOrRemoteSecret<AuthenticationServiceSecretKey>,
    /// The free plan's hard monthly AI cap, in cents at provider cost.
    /// Mandatory; set in Doppler.
    pub ai_usage_free_included_allowance_cents: ai_billing::IncludedAllowanceCents,
    /// In-plan AI allowance per Premium seat per period, in cents at provider
    /// cost. Mandatory; set in Doppler.
    pub ai_usage_included_allowance_cents: ai_billing::IncludedAllowanceCents,
    /// In-plan AI allowance per Max seat per period, in cents at provider
    /// cost. Mandatory; set in Doppler.
    pub ai_usage_max_included_allowance_cents: ai_billing::IncludedAllowanceCents,
    /// Markup on paid AI usage past the allowance, as a whole percent of
    /// provider cost. Mandatory; set in Doppler.
    pub ai_usage_overage_markup_percent: ai_billing::OverageMarkupPercent,
    /// The environment we are in.
    #[macro_config_default(Environment::new_or_prod())]
    pub environment: Environment,
    /// Optional physical fleet selection; absence attaches no computer fleet.
    pub computers_fleet: Option<ComputerFleetKind>,
    /// Days a Macro computer whose billing ended keeps its disk before it is
    /// destroyed; the timers the fleet operator fires use it. The same value
    /// authentication_service reads.
    #[macro_config_default(14)]
    pub computer_retention_days: u32,
    /// Days a Macro computer keeps running on a past-due subscription before
    /// it is turned off.
    #[macro_config_default(7)]
    pub computer_past_due_grace_days: u32,
    /// Dedicated OAuth encryption key; absent deployments keep Codex unavailable.
    pub codex_oauth_kms_key_id: CodexOauthKmsKeyId,
    /// Dedicated KMS key for custom connection logins; absent deployments
    /// cannot store them.
    pub custom_connections_kms_key_id: CustomConnectionsKmsKeyId,
    /// Comma-separated Kafka bootstrap servers.
    pub kafka_brokers: KafkaBrokers,
    /// MacroDB connection string; `agent_sessions` lives here.
    pub database_url: DatabaseUrl,
    /// Shared Redis used for cross-replica command forwarding.
    pub redis_uri: RedisUri,
    /// KMS key for the public MCP OAuth broker's authorization codes.
    pub mcp_oauth_kms_key_id: McpOauthKmsKeyId,
    /// Base URL of the Daytona REST API.
    #[macro_config_default(String::from("https://app.daytona.io/api"))]
    pub daytona_api_url: String,
    /// API key the Daytona client authenticates with. Empty means the
    /// managed (sandbox-provisioning) path is unarmed: external sessions
    /// still work, and a managed spawn fails loudly at spawn time.
    #[macro_config_default(String::new())]
    pub daytona_api_key: String,
    /// Name of the prebuilt Daytona snapshot to create sandboxes from. The
    /// image is expected to be built and pushed as a snapshot out of band,
    /// keeping image builds off the first-prompt critical path.
    #[macro_config_default(String::from("macro-agent-harness"))]
    pub daytona_snapshot: String,
    /// API key sandboxes run Anthropic models with. Injected into the
    /// sandbox environment at creation, where it activates opencode's
    /// `anthropic` provider — the only provider
    /// `crates/agent_harness/container/opencode.json` enables. Empty means
    /// sandboxes advertise no models and managed sessions cannot prompt.
    #[macro_config_default(String::new())]
    pub anthropic_api_key: String,
    /// LiveKit project key for agent call speech.
    pub livekit_api_key: LivekitApiKey,
    /// LiveKit project secret for agent call speech.
    pub livekit_api_secret: LivekitApiSecret,
    /// Run sandboxes on the local Docker daemon instead of Daytona.
    ///
    /// Default off: a deployed harness must keep using Daytona even if this
    /// binary is started with a copied local env file. `just run_local` sets
    /// it. Refused at boot unless `ENVIRONMENT=local`, because this path
    /// drives the host Docker daemon over a mounted socket.
    #[macro_config_default(false)]
    pub dev_dangerous_local_containers: bool,
    /// `docker`-compatible binary the local provider drives.
    #[macro_config_default(String::from("docker"))]
    pub local_container_docker_binary: String,
    /// Image the local provider creates sandboxes from.
    #[macro_config_default(String::from("macro-agent-harness:latest"))]
    pub local_container_image: String,
    /// Compose network local sandboxes join so this service can dial them.
    ///
    /// Required when `dev_dangerous_local_containers` is on: the harness is
    /// itself a container, so the address that works is one on a network both
    /// share. `just run_local` sets `{project}_services`.
    #[macro_config_default(String::new())]
    pub local_container_network: String,
    /// The bot this deployment answers for.
    ///
    /// Still configuration, because `@claude` and `@codex` are separate
    /// deployments of this same binary distinguished only by the bot they
    /// watch for, and those are user-owned bots with rows.
    ///
    /// Deliberately required, with no default. A default here would be the
    /// same silent-misconfiguration trap this binary already fell into once:
    /// a per-bot deployment that failed to set it would not fail, it would
    /// quietly become a second deployment of whatever the default was, split
    /// the shared consumer group with the real one, and answer half its
    /// mentions.
    pub harness_bot_id: Uuid,
    /// Model slug stamped onto sessions this deployment opens.
    #[macro_config_default(String::from("claude"))]
    pub harness_model: String,
    /// Harness slug stamped onto sessions this deployment opens.
    #[macro_config_default(String::from("opencode"))]
    pub harness_slug: String,
    /// A GitHub repository Cursor and in-process sessions are stamped with
    /// when nothing chose one. Unset (the default): none. Never the
    /// sandboxed coder's: it works on its owner's code project, a repository
    /// they picked, or an empty folder.
    pub harness_repo_url: Option<String>,
    /// Provider-qualified model id stamped onto sessions the in-memory bot opens.
    #[macro_config_default(String::from("anthropic/claude-sonnet-5-5"))]
    pub inmem_model: String,
    /// Harness slug stamped onto sessions the in-memory bot opens.
    #[macro_config_default(String::from("macro-inmem"))]
    pub inmem_harness_slug: String,
    /// Key for internal service-to-service calls (the connection gateway).
    pub internal_api_key: String,
    /// Key required by document storage's internal endpoints.
    pub document_storage_service_auth_key: String,
    /// Port the control routes are served on.
    #[macro_config_default(8101)]
    pub port: u16,
    /// Directory holding agent teammates' bare repos: the EFS volume every
    /// replica mounts in AWS, a compose volume locally. Must exist.
    pub repo_storage_root: std::path::PathBuf,
    /// Pushes to an agent repo are refused once it reaches this size.
    pub max_repo_size_bytes: u64,
    /// Push budget per agent repo, shared by every replica.
    pub pushes_per_minute: u32,
    /// Port the sandbox-facing egress proxy is served on.
    ///
    /// The shared gateway forwards `/agent-harness-egress/*` to this listener.
    /// The egress router reads sandbox session tokens from `Authorization`.
    #[macro_config_default(8102)]
    pub egress_port: u16,
    /// Optional host-reachable egress origin for external runtimes in local stacks.
    pub external_egress_base_url: Option<String>,
    /// OAuth client ID for the Pipedream API.
    pub pipedream_client_id: PipedreamClientId,
    /// OAuth client secret for the Pipedream API.
    pub pipedream_client_secret: PipedreamClientSecret,
    /// The Pipedream Connect project ID.
    pub pipedream_project_id: PipedreamProjectId,
    /// The Pipedream project environment (`development` or `production`).
    #[macro_config_default(default_pipedream_environment())]
    pub pipedream_environment: String,
    /// Base URL of the Pipedream API.
    #[macro_config_default(String::from(pipedream_mcp::outbound::api::DEFAULT_API_URL))]
    pub pipedream_api_url: String,
    /// URL of Pipedream's remote MCP server.
    #[macro_config_default(String::from(pipedream_mcp::outbound::api::DEFAULT_MCP_URL))]
    pub pipedream_mcp_url: String,
    /// RSA key Macro API tokens are signed with.
    pub macro_api_token_private_secret_key: LocalOrRemoteSecret<MacroApiTokenPrivateSecretKey>,
    /// AES key the custom MCP servers' stored OAuth credentials are encrypted with.
    pub mcp_credentials_key_secret_name: LocalOrRemoteSecret<McpCredentialsKeySecretName>,
    /// Issuer stamped into minted Macro API tokens.
    pub macro_api_token_issuer: MacroApiTokenIssuer,
    /// S3 bucket the Changes pane's patches are stored in, one object per
    /// capture under `agent-sessions/{session}/changes/`. Required: a
    /// harness that cannot store a patch cannot show a session's changes,
    /// and that is worth failing at boot rather than on the first capture.
    pub agent_session_changes_bucket: String,
    /// S3 bucket of pull request patches, owned by document-storage-service and
    /// shared with it, so a session capture reuses the patch a pull request
    /// viewer stored for the same base and head.
    pub github_pull_request_patch_bucket: String,
    /// Client id of the GitHub App installation tokens are minted for.
    pub github_sync_app_client_id: String,
    /// PEM private key of that App.
    pub github_sync_app_pem_secret_key: LocalOrRemoteSecret<GithubSyncAppPemSecretKey>,
    /// Lets a team-scoped bot with no acting user own the sessions it creates.
    pub enable_non_user_owners: EnableNonUserOwners,
    /// Which provider holds users' app grants; unset is Pipedream.
    pub connections_provider: ConnectionsProvider,
    /// The Composio project API key, required when the provider is Composio.
    pub composio_api_key_secret_name: OptionalLocalOrRemoteSecret<ComposioApiKeySecretName>,
    /// Which sandbox provider to run on; unset keeps the default.
    pub sandbox_provider: SandboxProvider,
    /// The agent37 workspace key, required when the provider is agent37.
    pub agent37_api_key: Agent37ApiKey,
    /// agent37's control API.
    pub agent37_api_url: Agent37ApiUrl,
    /// agent37's exec host.
    pub agent37_sandbox_url: Agent37SandboxUrl,
    /// Address of an instance port on agent37.
    pub agent37_instance_url_template: Agent37InstanceUrlTemplate,
    /// The registered agent37 template sandboxes boot.
    pub agent37_template: Agent37Template,
    /// agent37 instance type; unset is `vm`.
    pub agent37_instance_type: Agent37InstanceType,
    /// agent37 region; unset is `us`.
    pub agent37_region: Agent37Region,
    /// The egress host's IPv4 addresses, the only places an agent37 sandbox
    /// may reach. Never empty, never a name.
    pub agent37_egress_addresses: Agent37EgressAddresses,
    /// Tag on every agent37 instance this deployment creates.
    pub agent37_deployment: Agent37Deployment,
    /// agent37's vCPU-minute price, in nano-dollars.
    pub agent37_vcpu_minute_nanos: Agent37VcpuMinuteNanos,
    /// agent37's memory GB-minute price, in nano-dollars.
    pub agent37_memory_gb_minute_nanos: Agent37MemoryGbMinuteNanos,
    /// agent37's disk GB-minute price, in nano-dollars.
    pub agent37_disk_gb_minute_nanos: Agent37DiskGbMinuteNanos,
    /// The most orphaned agent37 instances one sweep deletes.
    pub agent37_sweep_max_deletes: Agent37SweepMaxDeletes,
    /// Seconds an agent37 instance must exist before a sweep may delete it.
    pub agent37_sweep_min_age_secs: Agent37SweepMinAgeSecs,
    /// Whether the stopped-disk sweep deletes or only alerts.
    pub agent37_stopped_disk_delete: Agent37StoppedDiskDelete,
    /// Warm pool members kept running.
    pub agent37_pool_running: Agent37PoolRunning,
    /// Warm pool members kept stopped.
    pub agent37_pool_stopped: Agent37PoolStopped,
    /// The opencode runner's template; unset keeps chats in process.
    pub agent37_runner_template: Agent37RunnerTemplate,
    /// Minutes an idle runner is kept; unset is 10.
    pub agent37_runner_idle_minutes: Agent37RunnerIdleMinutes,
    /// The runner's shape; unset is `2x4`.
    pub agent37_runner_shape: Agent37RunnerShape,
    /// A runner turn's idle limit; unset is 300 seconds.
    pub opencode_turn_idle_secs: OpencodeTurnIdleSecs,
    /// A chat turn's tool-call limit; unset is 40.
    pub ai_turn_max_tool_calls: AiTurnMaxToolCalls,
    /// A chat turn's identical-call limit; unset is 3.
    pub ai_turn_max_repeats: AiTurnMaxRepeats,
    /// Skill routing's setting; unset is on.
    pub ai_skill_routing: AiSkillRouting,
    /// The workspace map's setting; unset is on.
    pub ai_workspace_map: AiWorkspaceMap,
    /// The chats' default engine; unset is `inmem`.
    pub ai_runtime_default: AiRuntimeDefault,
    /// Owners whose chats run on opencode.
    pub ai_runtime_opencode_owners: AiRuntimeOpencodeOwners,
}

impl Config {
    /// The AI pricing every billing component is composed with. Every value
    /// is validated when the configuration loads.
    pub fn ai_pricing(&self) -> ai_billing::AiPricing {
        ai_billing::AiPricing::new(
            ai_billing::PlanAllowances {
                free: self.ai_usage_free_included_allowance_cents,
                premium: self.ai_usage_included_allowance_cents,
                max: self.ai_usage_max_included_allowance_cents,
            },
            self.ai_usage_overage_markup_percent,
        )
    }

    /// Resolve the optional key from Doppler or the deployment-injected environment.
    pub fn codex_oauth_kms_key_id(&self) -> Option<String> {
        self.codex_oauth_kms_key_id
            .value()
            .map(str::to_owned)
            .or_else(|| {
                CodexOauthKmsKeyId::new().and_then(|value| value.value().map(str::to_owned))
            })
            .filter(|value| !value.trim().is_empty())
    }

    /// The custom connections KMS key, from Doppler or the environment.
    pub fn custom_connections_kms_key_id(&self) -> Option<String> {
        self.custom_connections_kms_key_id
            .value()
            .map(str::to_owned)
            .or_else(|| {
                CustomConnectionsKmsKeyId::new().and_then(|value| value.value().map(str::to_owned))
            })
            .filter(|value| !value.trim().is_empty())
    }

    /// How long a session's command worker waits for its next command before
    /// it releases the quiet session and exits. Shorter than
    /// [`MIN_AGENT_SESSION_IDLE_TIMEOUT_SECS`] is refused rather than
    /// clamped: a session could then release between any two of its commands
    /// and every prompt would rebuild it from the log.
    pub fn agent_session_idle_timeout(&self) -> anyhow::Result<std::time::Duration> {
        if self.agent_session_idle_timeout_secs < MIN_AGENT_SESSION_IDLE_TIMEOUT_SECS {
            anyhow::bail!(
                "AGENT_SESSION_IDLE_TIMEOUT_SECS must be at least \
                 {MIN_AGENT_SESSION_IDLE_TIMEOUT_SECS} seconds, got {}",
                self.agent_session_idle_timeout_secs
            );
        }
        Ok(std::time::Duration::from_secs(
            self.agent_session_idle_timeout_secs,
        ))
    }

    /// The parsed `ENABLE_NON_USER_OWNERS` gate. Missing is disabled.
    pub fn non_user_owners(&self) -> anyhow::Result<NonUserOwners> {
        NonUserOwners::from_config_value(self.enable_non_user_owners.value())
            .context("ENABLE_NON_USER_OWNERS must be `true` or `false`")
    }

    /// Where this host's settlement requests go: the authentication service
    /// while `ENABLE_AI_USAGE_BILLING` is true; nowhere otherwise.
    pub fn settlement_route(&self) -> anyhow::Result<ai_billing::composition::SettlementRoute> {
        Ok(ai_billing::composition::SettlementRoute::from_policy(
            self.enable_ai_usage_billing,
            self.auth_service_client()?,
        )?)
    }

    /// The internal authentication service client. The key is required at
    /// startup, so this is always `Some`; a blank key is an error rather than
    /// a silent downgrade of settlement, admission or funding. The `Option`
    /// stays so call sites shared with upstream compose unchanged.
    pub fn auth_service_client(
        &self,
    ) -> anyhow::Result<Option<std::sync::Arc<authentication_service_client::AuthServiceClient>>>
    {
        let key = self.authentication_service_secret_key.as_ref();
        anyhow::ensure!(
            !key.trim().is_empty(),
            "AUTHENTICATION_SERVICE_SECRET_KEY is set but blank"
        );
        Ok(Some(std::sync::Arc::new(
            authentication_service_client::AuthServiceClient::new(
                key.to_owned(),
                macro_service_urls::AuthServiceUrl::new()?.to_string(),
            ),
        )))
    }

    /// Reads GitHub account-link tokens, so GitHub's MCP server needs no
    /// separate authorization.
    pub fn linked_github_tokens(
        &self,
    ) -> anyhow::Result<std::sync::Arc<dyn mcp_client::domain::ports::LinkedGithubTokens>> {
        let client = self
            .auth_service_client()?
            .context("the authentication service client is not configured")?;
        Ok(std::sync::Arc::new(
            mcp_client::outbound::auth_service_github_tokens::AuthServiceGithubTokens::new(
                client.as_ref().clone(),
            ),
        ))
    }

    /// Load the configuration from the environment.
    pub fn from_env() -> anyhow::Result<Self> {
        let enforcement = ai_usage::config::load_ai_usage_enforcement()
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        let billing = ai_billing::config::load_ai_usage_billing()
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        let mut config = macro_config::ConfigLoader::load::<Config>()
            .context("failed to load agent harness service config")?;
        config.enable_ai_usage_enforcement = enforcement;
        config.enable_ai_usage_billing = billing;
        Ok(config)
    }
}

macro_env_var::env_vars! {
    /// Public MCP OAuth configuration.
    pub struct FusionauthBaseUrl;
    /// Public MCP OAuth configuration.
    pub struct FusionauthClientId;
    /// Public MCP OAuth configuration.
    pub struct FusionauthApiKeySecretKey;
    /// Public MCP OAuth configuration.
    pub struct FusionauthClientSecretKey;
    /// Public MCP OAuth configuration.
    pub struct GoogleClientId;
    /// Public MCP OAuth configuration.
    pub struct GoogleClientSecretKey;
    /// OpenAI domain verification token for the ChatGPT Apps Directory,
    /// served at `/.well-known/openai-apps-challenge`.
    pub struct OpenaiDomainVerificationToken;
}
macro_env_var::maybe_env_vars! {
    /// Optional public MCP OAuth configuration.
    pub struct FusionauthPublicUrl;
    /// `MACRO_MCP_ALLOW_HTTP=on` lets a deployed host dial its macro MCP
    /// upstream over plain http, for an upstream on the same host's private
    /// network. Off (unset) refuses an http URL outside a local stack.
    pub struct MacroMcpAllowHttp;
    /// Optional public MCP OAuth configuration.
    pub struct McpAllowedRedirectHosts;
}

/// Explicit selection shared by startup and Doppler validation.
#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputerFleetKind {
    Incus,
    Docker,
}

/// Required settings for the selected fleet; unselected groups are not loaded.
pub enum ComputerFleetConfig {
    Incus(IncusFleetSettings),
    Docker(DockerFleetSettings),
}

impl Config {
    /// Docker fleets are local infrastructure, never a deployed fallback.
    pub fn validate_fleet_selection(&self) -> macro_config::MacroConfigResult<()> {
        if matches!(self.computers_fleet, Some(ComputerFleetKind::Docker))
            && !matches!(self.environment, Environment::Local)
        {
            return Err(macro_config::MacroConfigError::Deserialize(
                "COMPUTERS_FLEET=docker is only available in local environments".to_owned(),
            ));
        }
        Ok(())
    }

    /// Macro computers' retention and past-due grace.
    pub fn computer_billing_policy(
        &self,
    ) -> macro_config::MacroConfigResult<hosted_runtimes::domain::lifecycle::BillingPolicy> {
        hosted_runtimes::domain::lifecycle::BillingPolicy::from_days(
            self.computer_retention_days,
            self.computer_past_due_grace_days,
        )
        .map_err(|error| macro_config::MacroConfigError::Deserialize(error.to_string()))
    }

    /// Load only the required settings for the explicitly selected fleet.
    pub fn computer_fleet(&self) -> macro_config::MacroConfigResult<Option<ComputerFleetConfig>> {
        self.validate_fleet_selection()?;
        match self.computers_fleet {
            Some(ComputerFleetKind::Incus) => {
                let settings: IncusFleetSettings = macro_config::load()?;
                settings.validate()?;
                Ok(Some(ComputerFleetConfig::Incus(settings)))
            }
            Some(ComputerFleetKind::Docker) => {
                let settings: DockerFleetSettings = macro_config::load()?;
                settings.validate()?;
                Ok(Some(ComputerFleetConfig::Docker(settings)))
            }
            None => Ok(None),
        }
    }
}

/// Required Incus fleet configuration.
#[derive(macro_config::MacroConfig)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub struct IncusFleetSettings {
    pub computers_control_plane_id: String,
    pub computers_host_name: String,
    pub computers_image: String,
    pub computers_agent_image: String,
    pub computers_host_reserve_gb: u32,
    pub computers_oversell_factor: u32,
    pub computers_incus_request_timeout_secs: u64,
    pub computers_incus_connect_timeout_secs: u64,
    pub computers_incus_operation_wait_secs: u32,
    pub computers_incus_state_change_timeout_secs: u32,
    pub computers_incus_operation_waits: u32,
    pub computers_incus_shutdown_grace_secs: u64,
    pub computers_incus_profile: String,
    pub computers_incus_storage_pool: String,
    pub computers_incus_url: String,
    pub computers_incus_client_cert: String,
    pub computers_incus_client_key: String,
    pub computers_incus_server_cert: String,
}

/// Required Docker fleet configuration.
#[derive(macro_config::MacroConfig)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub struct DockerFleetSettings {
    pub computers_control_plane_id: String,
    pub computers_host_name: String,
    pub computers_image: String,
    pub computers_agent_image: String,
    pub computers_host_reserve_gb: u32,
    pub computers_oversell_factor: u32,
    pub computers_docker_network: String,
    pub computers_docker_enrollment_dir: String,
    pub computers_docker_memory_gb: u32,
}

impl IncusFleetSettings {
    pub fn validate(&self) -> macro_config::MacroConfigResult<()> {
        for (name, value) in [
            (
                "COMPUTERS_CONTROL_PLANE_ID",
                self.computers_control_plane_id.as_str(),
            ),
            ("COMPUTERS_HOST_NAME", self.computers_host_name.as_str()),
            ("COMPUTERS_IMAGE", self.computers_image.as_str()),
            ("COMPUTERS_AGENT_IMAGE", self.computers_agent_image.as_str()),
            (
                "COMPUTERS_INCUS_PROFILE",
                self.computers_incus_profile.as_str(),
            ),
            (
                "COMPUTERS_INCUS_STORAGE_POOL",
                self.computers_incus_storage_pool.as_str(),
            ),
            ("COMPUTERS_INCUS_URL", self.computers_incus_url.as_str()),
            (
                "COMPUTERS_INCUS_CLIENT_CERT",
                self.computers_incus_client_cert.as_str(),
            ),
            (
                "COMPUTERS_INCUS_CLIENT_KEY",
                self.computers_incus_client_key.as_str(),
            ),
            (
                "COMPUTERS_INCUS_SERVER_CERT",
                self.computers_incus_server_cert.as_str(),
            ),
        ] {
            if value.trim().is_empty() {
                return Err(macro_config::MacroConfigError::MissingRequiredValue(name));
            }
        }
        if self.computers_oversell_factor == 0 {
            return Err(macro_config::MacroConfigError::Deserialize(
                "COMPUTERS_OVERSELL_FACTOR must be positive".into(),
            ));
        }
        Ok(())
    }
}

impl DockerFleetSettings {
    pub fn validate(&self) -> macro_config::MacroConfigResult<()> {
        for (name, value) in [
            (
                "COMPUTERS_CONTROL_PLANE_ID",
                self.computers_control_plane_id.as_str(),
            ),
            ("COMPUTERS_HOST_NAME", self.computers_host_name.as_str()),
            ("COMPUTERS_IMAGE", self.computers_image.as_str()),
            ("COMPUTERS_AGENT_IMAGE", self.computers_agent_image.as_str()),
            (
                "COMPUTERS_DOCKER_NETWORK",
                self.computers_docker_network.as_str(),
            ),
            (
                "COMPUTERS_DOCKER_ENROLLMENT_DIR",
                self.computers_docker_enrollment_dir.as_str(),
            ),
        ] {
            if value.trim().is_empty() {
                return Err(macro_config::MacroConfigError::MissingRequiredValue(name));
            }
        }
        if self.computers_oversell_factor == 0 {
            return Err(macro_config::MacroConfigError::Deserialize(
                "COMPUTERS_OVERSELL_FACTOR must be positive".into(),
            ));
        }
        Ok(())
    }
}
