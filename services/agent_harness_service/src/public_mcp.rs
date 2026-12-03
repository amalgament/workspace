//! Public workspace MCP and OAuth, hosted on the harness's public listener.
mod agent_actions;
mod agent_keys;
mod analytics;
pub(crate) mod in_app;
pub(crate) mod connections;
pub(crate) mod held_deletes;
mod macro_api_tokens;
mod markdown_images;
#[cfg(test)]
mod test;
mod tool_response;
mod tool_service;

use crate::config::Config;
use analytics::McpAnalytics;
use anyhow::Context;
use cursor_api_key::cipher::AwsKmsCiphertexts;
use macro_auth::middleware::decode_jwt::JwtValidationArgs;
use mcp_auth_proxy::{
    domain::{
        redirect_uri::RedirectUriPolicy,
        resource::McpResources,
        service::{McpAuthProxyService, McpAuthProxyServiceDeps, McpAuthProxyServiceImpl},
    },
    outbound::{
        email_sign_in::AuthServiceEmailCodes,
        fusionauth::FusionAuthOAuthProvider,
        platform::{PlatformCodeRedeemer, PlatformSignInProvider},
        postgres::PostgresAuthStore,
        redis::{RedisClientRegistry, RedisInflightAuth},
        redis_cutover::{RedisCutoverAuthStore, backfill_from_redis},
    },
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use secretsmanager_client::LocalOrRemoteSecret;
use std::sync::Arc;
use tool_service::{AuthenticatedToolService, CodeModeSurface};

/// User-scoped code execution.
pub struct PublicCodeMode {
    pub service: Arc<dyn agent_code_mode::domain::UserCodeMode>,
}

/// The code mode this deployment offers its public MCP clients.
///
/// Amalgament: none under prepaid AI. Code mode replaces the tool list with
/// `ExecuteCode`, `DescribeCodeTools` and `ReadCodeDocs`, and a program's
/// calls are not admitted or charged one by one, so the public server
/// refuses `ExecuteCode` there (`agent_actions::BLOCKED`); offering code
/// mode would leave clients with no usable tool. They stay in standard mode,
/// where every tool call is admitted and charged.
pub fn offered_code_mode(
    code_mode: Option<PublicCodeMode>,
    prepaid_required: bool,
) -> Option<PublicCodeMode> {
    code_mode.filter(|_| !prepaid_required)
}

/// Browser-based MCP clients Macro has vetted, whose users skip the consent
/// screen. Any other `https` client works too, after the user approves it.
const DEFAULT_MCP_ALLOWED_REDIRECT_HOSTS: [&str; 5] = [
    "claude.ai",
    "chatgpt.com",
    "chat.openai.com",
    "cursor.com",
    "www.cursor.com",
];

/// Build public MCP routes using the harness's shared tools and identities.
#[expect(
    clippy::too_many_arguments,
    reason = "each argument is a separate harness resource the router shares; bundling them only moves the list"
)]
pub async fn router(
    config: &Config,
    secrets: &secretsmanager_client::SecretsManager,
    tool_context: ai_tools::ToolServiceContext,
    db: sqlx::PgPool,
    kms: aws_sdk_kms::Client,
    jwt_args: JwtValidationArgs,
    background_tasks: tokio_util::task::TaskTracker,
    cancellation: tokio_util::sync::CancellationToken,
    code_mode: Option<PublicCodeMode>,
    rollout: crate::anthropic_gateway::brain::BrainRollout,
    admission: Arc<dyn ai_billing::AiAdmissionService>,
    server_analytics: crate::server_analytics::ServerAnalytics,
    connections: Option<Arc<connections::McpConnections>>,
    held_deletes: Option<Arc<dyn held_deletes::DeleteApprovals>>,
) -> anyhow::Result<axum::Router> {
    let public_url = macro_service_urls::McpPublicUrl::new()?;
    let (auth_proxy, backfill) = build_auth_proxy(
        config,
        secrets,
        &public_url,
        db.clone(),
        kms,
        jwt_args.clone(),
    )
    .await?;
    // Agent teammates' brains authenticate with their own Macro API key; no
    // one else's user key is accepted here.
    // Amalgament: under prepaid AI no API key is accepted at all, as before
    // this path existed; every caller signs in.
    let user_api_keys = (!ai_usage::config::requires_prepaid_financial_scope()).then(|| {
        Arc::new(agent_keys::AgentUserApiKeys::new(
            macro_authorization::PgUserApiKeyAuthorizer::new(
                macro_authorization::PgUserApiKeyAuthorizationRepo::new(db.clone()),
            ),
            rollout,
        )) as Arc<dyn mcp_auth_proxy::domain::user_api_keys::McpUserApiKeys>
    });
    let analytics = McpAnalytics::new(server_analytics);
    let auth_failures = analytics.clone();
    let item_base_url = macro_service_urls::AppServiceUrl::new()?.to_string();
    // Links go to readers off the host; bytes are read in-network. On the
    // single host the service URL is an internal name no MCP client resolves.
    let static_file_base_url = macro_service_urls::StaticFilePublicUrl::new()?.parse_url()?;
    let static_file_fetch_url =
        url::Url::parse(macro_service_urls::StaticFileServiceUrl::new()?.as_ref())?;
    let mcp_public_host = public_url
        .parse_url()?
        .host_str()
        .context("public MCP URL has no host")?
        .to_owned();
    let service_host = macro_service_urls::McpServiceUrl::new()?
        .parse_url()?
        .host_str()
        .context("MCP service URL has no host")?
        .to_owned();
    // Built once: the factory runs per request in stateless mode.
    let tools = ai_tools::tools_for(ai_tools::AiHost::Mcp).toolset;
    // Shared across requests, so rate limits and the gate see every call.
    let agent_actions = Arc::new(agent_actions::AgentActions::from_config(
        config,
        config.auth_service_client()?,
        admission,
    ));
    // An in-app session's delete runs on its approved egress card.
    let in_app_deletes: Arc<dyn in_app::InAppDeleteApprovals> = Arc::new(in_app::CardApprovals::new(
        agent_egress::outbound::tool_approvals::PgToolApprovalStore::new(db.clone()),
    ));
    let code_mode = code_mode.map(|code_mode| {
        Arc::new(CodeModeSurface {
            tools: Arc::new(agent_code_mode::inbound::toolset::user_toolset()),
            service: code_mode.service,
            cognition: tool_context.cognition_tool_context.service.clone(),
        })
    });
    // Create the MCP service with authenticated tool handler
    let mcp_service = StreamableHttpService::new(
        move || {
            let service = AuthenticatedToolService::new(
                tools.clone(),
                tool_context.clone(),
                item_base_url.clone(),
                static_file_base_url.clone(),
                analytics.clone(),
            )
            .with_static_file_fetch_url(static_file_fetch_url.clone())
            .with_agent_actions(agent_actions.clone())
            .with_connections(connections.clone())
            .with_in_app_deletes(Some(in_app_deletes.clone()))
            .with_held_deletes(held_deletes.clone());
            Ok(match &code_mode {
                Some(code_mode) => service.with_code_mode(code_mode.clone()),
                None => service,
            })
        },
        Arc::new(LocalSessionManager::default()),
        server_config(mcp_public_host, service_host),
    );

    background_tasks.spawn(backfill);
    let cleanup_state = auth_proxy.clone();
    background_tasks.spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            tokio::select! {
                _ = cancellation.cancelled() => break,
                _ = interval.tick() => {
                    if let Err(error) = cleanup_state.cleanup_expired().await {
                        tracing::error!(error = ?error, "MCP OAuth cleanup failed");
                    }
                }
            }
        }
    });
    // OAuth router has its own CORS and bearer middleware; mount outside the
    // browser API layers, with the same tracing layer as the harness API.
    // Serves the ChatGPT Apps Directory domain verification token.
    let openai_domain_verification_token =
        config.openai_domain_verification_token.as_ref().to_string();
    Ok(mcp_auth_proxy::inbound::axum_router::mounted_mcp_router(
        user_api_keys,
        auth_proxy,
        jwt_args,
        mcp_service,
    )
    .route(
        "/.well-known/openai-apps-challenge",
        axum::routing::get(move || async move { openai_domain_verification_token }),
    )
    .layer(axum::middleware::from_fn_with_state(
        auth_failures,
        analytics::observe_auth_failures,
    ))
    .layer(
        macro_tower_layers::MacroRequestIdAndTracingLayer::new(std::time::Duration::from_millis(
            200,
        ))
        .into_inner(),
    ))
}

/// The broker, and the one-off copy of its Redis state into Postgres to run
/// in the background.
async fn build_auth_proxy(
    config: &Config,
    secretsmanager_client: &secretsmanager_client::SecretsManager,
    public_url: &macro_service_urls::McpPublicUrl,
    db: sqlx::PgPool,
    kms: aws_sdk_kms::Client,
    jwt_args: JwtValidationArgs,
) -> anyhow::Result<(
    McpAuthProxyServiceImpl<RedisCutoverAuthStore>,
    impl Future<Output = ()> + Send + 'static,
)> {
    let mcp_public_url = public_url.to_string();
    let mcp_oauth_redirect_uri = format!("{mcp_public_url}/oauth/callback");
    let email_codes = AuthServiceEmailCodes::new(
        &macro_service_urls::AuthServiceUrl::new()?,
        mcp_oauth_redirect_uri.clone(),
    )
    .context("failed to initialize MCP email sign-in")?;

    let fusionauth_api_key = LocalOrRemoteSecret::new_from_secret_manager(
        config.fusionauth_api_key_secret_key.as_ref().to_owned(),
        secretsmanager_client,
    )
    .await
    .context("failed to load FusionAuth API key")?;

    let fusionauth_client_secret = LocalOrRemoteSecret::new_from_secret_manager(
        config.fusionauth_client_secret_key.as_ref().to_owned(),
        secretsmanager_client,
    )
    .await
    .context("failed to load FusionAuth client secret")?;

    let google_client_secret = LocalOrRemoteSecret::new_from_secret_manager(
        config.google_client_secret_key.as_ref().to_owned(),
        secretsmanager_client,
    )
    .await
    .context("failed to load Google client secret")?;

    let fusionauth_public_url = config
        .fusionauth_public_url
        .value()
        .unwrap_or(config.fusionauth_base_url.as_ref())
        .to_owned();
    let fusionauth_client = fusionauth::FusionAuthClient::new(
        fusionauth_api_key.as_ref().to_owned(),
        config.fusionauth_client_id.as_ref().to_owned(),
        fusionauth_client_secret.as_ref().to_owned(),
        config.fusionauth_base_url.as_ref().to_owned(),
        mcp_oauth_redirect_uri,
        config.google_client_id.as_ref().to_owned(),
        google_client_secret.as_ref().to_owned(),
    )
    .with_public_url(fusionauth_public_url);

    // Sign-in through the Amalgament platform when MCP_PLATFORM_SIGN_IN_URL is
    // set; FusionAuth then only refreshes and revokes, and every refresh asks
    // the bridge whether the person is still a member. A set but blank value
    // is a configuration error, never a silent fall back to the Google IdP.
    let (auth_provider, grant_holder_check): (
        Arc<dyn mcp_auth_proxy::domain::ports::OAuthProvider>,
        Option<Arc<dyn mcp_auth_proxy::domain::ports::GrantHolderCheck>>,
    ) = match config.mcp_platform_sign_in_url.as_deref() {
        Some(start_url) => {
            anyhow::ensure!(
                !start_url.trim().is_empty(),
                "MCP_PLATFORM_SIGN_IN_URL is set but blank"
            );
            let auth_service = config
                .auth_service_client()?
                .context("MCP_PLATFORM_SIGN_IN_URL needs AUTHENTICATION_SERVICE_SECRET_KEY")?;
            tracing::info!(%start_url, "MCP clients sign in through the Amalgament platform");
            (
                Arc::new(
                    PlatformSignInProvider::new(
                        start_url,
                        Arc::new(AuthServiceRedeemer(Arc::clone(&auth_service))),
                        Arc::new(FusionAuthOAuthProvider::refresh_only(fusionauth_client)),
                    )
                    .context("invalid MCP_PLATFORM_SIGN_IN_URL")?,
                ),
                Some(Arc::new(BridgeHolderCheck {
                    auth_service,
                    jwt_args: jwt_args.clone(),
                })),
            )
        }
        None => (
            Arc::new(
                FusionAuthOAuthProvider::new(fusionauth_client)
                    .await
                    .context("failed to initialize MCP auth provider")?,
            ),
            None,
        ),
    };
    let redis_client = redis::Client::open(config.redis_uri.as_ref().to_owned())
        .context("failed to initialize redis client for MCP auth proxy")?;
    let legacy_clients = Arc::new(RedisClientRegistry::new(redis_client.clone()));
    let macro_api_tokens = macro_api_tokens::SignedMacroApiTokens {
        signer: agent_egress::outbound::macro_mcp::MacroApiTokenSigner::new(
            db.clone(),
            config.macro_api_token_issuer.as_ref(),
            config.macro_api_token_private_secret_key.as_ref(),
        ),
        jwt_args,
    };
    let postgres = PostgresAuthStore::new(
        db,
        Arc::new(AwsKmsCiphertexts::new(
            kms,
            config.mcp_oauth_kms_key_id.as_ref().to_owned(),
        )),
    );
    let store = Arc::new(RedisCutoverAuthStore::new(
        postgres.clone(),
        legacy_clients.clone(),
        Arc::new(RedisInflightAuth::new(redis_client)),
    ));
    let backfill = async move {
        // Failure leaves the lazy fallback to copy entries as they are used;
        // the next deploy retries the rest.
        if let Err(error) = backfill_from_redis(&legacy_clients, &postgres).await {
            tracing::error!(error = ?error, "MCP OAuth backfill from Redis failed");
        }
    };

    let redirect_uri_policy = build_redirect_uri_policy(config);
    tracing::info!(
        allowed_https_redirect_hosts = ?redirect_uri_policy.allowed_https_hosts().collect::<Vec<_>>(),
        "initialized MCP OAuth redirect URI policy"
    );

    // The ChatGPT MCP server is its own Worker that the broker signs in for.
    let resources = McpResources::new(
        harness_mcp_resource(&mcp_public_url),
        format!("{}/mcp", macro_service_urls::McpChatgptServiceUrl::new()?),
    );
    let auth_proxy = McpAuthProxyServiceImpl::new(McpAuthProxyServiceDeps {
        public_url: mcp_public_url,
        redirect_uri_policy,
        inflight_auth: store.clone(),
        client_registrations: store.clone(),
        refresh_token_bindings: store,
        oauth_provider: auth_provider,
        grant_holder_check,
        email_codes: Arc::new(email_codes),
        resources,
        macro_api_tokens: Arc::new(macro_api_tokens),
    });
    Ok((auth_proxy, backfill))
}

/// Redeems the platform sign-in code through the authentication service,
/// which owns the identity bridge and FusionAuth's passwordless pair.
struct AuthServiceRedeemer(Arc<authentication_service_client::AuthServiceClient>);

impl PlatformCodeRedeemer for AuthServiceRedeemer {
    fn redeem<'a>(
        &'a self,
        code: &'a str,
        session: &'a str,
    ) -> mcp_auth_proxy::domain::ports::UpstreamTokensFuture<'a> {
        Box::pin(async move {
            let tokens = self
                .0
                .amalgament_redeem_mcp_code(code, session)
                .await
                .map_err(|error| {
                    mcp_auth_proxy::domain::ports::UpstreamGrantError::Failed(anyhow::anyhow!(
                        "platform sign-in code refused: {error}"
                    ))
                })?;
            Ok(mcp_auth_proxy::domain::models::UpstreamTokens {
                access_token: tokens.access_token.into(),
                refresh_token: tokens.refresh_token.into(),
                expires_in: tokens.expires_in,
            })
        })
    }
}

/// At every MCP refresh, asks the identity bridge whether the person the new
/// access token names is still a member of the organization.
struct BridgeHolderCheck {
    auth_service: Arc<authentication_service_client::AuthServiceClient>,
    jwt_args: JwtValidationArgs,
}

impl mcp_auth_proxy::domain::ports::GrantHolderCheck for BridgeHolderCheck {
    fn still_current<'a>(
        &'a self,
        access_token: &'a mcp_auth_proxy::domain::models::AccessToken,
        client_id: &'a str,
    ) -> mcp_auth_proxy::domain::ports::HolderCheckFuture<'a> {
        Box::pin(async move {
            let token = macro_auth::middleware::decode_jwt::validate_macro_access_token(
                access_token.as_str(),
                &self.jwt_args,
            )
            .map_err(|error| {
                anyhow::anyhow!("refreshed MCP access token did not validate: {error:?}")
            })?;
            self.auth_service
                .amalgament_mcp_holder_current(&token.macro_user_id, client_id)
                .await
                .map_err(|error| anyhow::anyhow!("membership check failed: {error}"))
        })
    }
}

/// Builds the redirect URI policy the broker enforces at registration and at
/// authorize. The configured host list, or the built-in default, names the
/// `https` hosts trusted without the consent screen.
/// The harness MCP transport URL its protected-resource metadata advertises.
/// A public URL on its own host (`https://mcp.example.com`) serves the
/// transport at `/mcp`; one already mounted under `/mcp`
/// (`https://console.example.com/mcp`) is the transport URL itself. MCP
/// clients compare this `resource` with the URL they connect to and refuse a
/// sign-in when they differ.
fn harness_mcp_resource(public_url: &str) -> String {
    let trimmed = public_url.trim_end_matches('/');
    if trimmed.ends_with("/mcp") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}/mcp")
    }
}

fn build_redirect_uri_policy(config: &Config) -> RedirectUriPolicy {
    match config.mcp_allowed_redirect_hosts.value() {
        Some(hosts) => RedirectUriPolicy::new(hosts.split(',')),
        None => RedirectUriPolicy::new(DEFAULT_MCP_ALLOWED_REDIRECT_HOSTS),
    }
}

/// Public and typed service origins share this authenticated MCP transport.
fn server_config(public_host: String, service_host: String) -> StreamableHttpServerConfig {
    let mut config = StreamableHttpServerConfig::default().with_allowed_hosts([
        public_host,
        service_host,
        "localhost".into(),
        "127.0.0.1".into(),
        "gateway.macro.com".into(),
        "dev-gateway.macro.com".into(),
    ]);
    config.legacy_session_mode = false;
    config.json_response = true;
    config
}
