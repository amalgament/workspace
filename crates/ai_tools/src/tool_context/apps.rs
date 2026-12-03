//! Apps composition shared by every tool host: the same service the
//! `/apps` routes use, with named queries running through the host's Soup.
use super::*;

/// The apps service the tools call.
pub type ToolAppsService = ::workspace_apps::domain::service::AppServiceImpl<
    ::workspace_apps::outbound::pg_app_repo::PgAppRepo,
    ToolEntityAccessService,
    ::workspace_query::WorkspaceQueryImpl<Arc<ToolSoupService>>,
    // RunAppAction runs an app's actions and queries as the person, under
    // the same per-viewer per-app limit as the app itself, which the host
    // hands in (the shared Redis one in every serving host).
    ::workspace_apps::domain::ports::DynQueryRateLimit,
    // A saved manifest is checked against what the saver can open.
    ::workspace_apps::outbound::databases_app_data::DatabasesAppData<
        ToolDatabasesService,
        ToolEntityAccessService,
        ToolSoupService,
        ToolContactsService,
    >,
    // A teammate's save that uses a database they cannot share asks its owner.
    ToolAppShareRequests,
    // An app's createTask action makes the task, the AI acting for the person.
    ToolAppTasks,
>;

/// How RunAppAction creates the task an app's createTask action makes: as
/// the AI acting for the person, through the document tools' creator, or
/// not at all in a host without one.
pub enum ToolAppTasks {
    /// Create it through the document creator.
    Documents(
        ::workspace_apps::outbound::document_tasks::DocumentAppTasks<
            documents::inbound::toolset::DefaultDocumentToolCreator<ToolDocumentService>,
        >,
    ),
    /// Refuse it.
    Off,
}

impl ToolAppTasks {
    /// Tasks made through `creator`, by the agent the tools act as (each
    /// run names it), for the person.
    pub fn over(
        creator: documents::inbound::toolset::DefaultDocumentToolCreator<ToolDocumentService>,
    ) -> Self {
        Self::Documents(
            ::workspace_apps::outbound::document_tasks::DocumentAppTasks::new(creator),
        )
    }
}

impl ::workspace_apps::domain::ports::AppTasks for ToolAppTasks {
    async fn create_task(
        &self,
        user: &MacroUserIdStr<'static>,
        task: ::workspace_apps::domain::models::NewAppTask,
    ) -> Result<String, ::workspace_apps::domain::models::AppDataError> {
        match self {
            Self::Documents(tasks) => tasks.create_task(user, task).await,
            Self::Off => ::workspace_apps::domain::ports::NoAppTasks.create_task(user, task).await,
        }
    }
}

/// How the tools ask a database's owner to share it: through the
/// notification ingress queue, or not at all in a host without one.
pub enum ToolAppShareRequests {
    /// Ask through the notification ingress queue.
    Notify(
        ::workspace_apps::outbound::notify_owners::NotifyDatabaseOwners<
            notification::domain::service::SqsNotificationIngress<
                notification::outbound::queue::SqsQueue,
            >,
        >,
    ),
    /// Ask nobody.
    Off,
}

impl ToolAppShareRequests {
    /// Ask through a host's notification ingress.
    pub fn over_ingress(
        ingress: Arc<
            notification::domain::service::SqsNotificationIngress<
                notification::outbound::queue::SqsQueue,
            >,
        >,
    ) -> Self {
        Self::Notify(::workspace_apps::outbound::notify_owners::NotifyDatabaseOwners(ingress))
    }

    /// Ask through the notification ingress queue over `sqs`.
    pub fn over_sqs(sqs: aws_sdk_sqs::Client) -> Self {
        Self::Notify(::workspace_apps::outbound::notify_owners::NotifyDatabaseOwners(
            Arc::new(notification::domain::service::SqsNotificationIngress {
                queue: notification::outbound::queue::SqsQueue::new(
                    sqs,
                    macro_queues::NotificationIngressQueue::new().to_string(),
                ),
            }),
        ))
    }
}

impl ::workspace_apps::domain::ports::DataShareRequests for ToolAppShareRequests {
    async fn ask_owner(
        &self,
        request: ::workspace_apps::domain::models::DataShareRequest,
    ) -> Result<bool, rootcause::Report> {
        match self {
            Self::Notify(notify) => notify.ask_owner(request).await,
            Self::Off => Ok(false),
        }
    }
}

/// Apps tool context for every AI host.
pub type ToolAppsToolContext =
    ::workspace_apps::inbound::toolset::AppsToolContext<ToolAppsService, ToolEntityAccessService>;

/// Build the apps tools over the host's pool, access checks and Soup.
pub fn build_apps_tool_context(
    pool: sqlx::PgPool,
    databases: &ToolDatabasesToolContext,
    soup_service: Arc<ToolSoupService>,
    share_requests: ToolAppShareRequests,
    tasks: ToolAppTasks,
    run_limit: ::workspace_apps::domain::ports::DynQueryRateLimit,
) -> ToolAppsToolContext {
    let app_data = || {
        ::workspace_apps::outbound::databases_app_data::DatabasesAppData::new(
            databases.service.clone(),
            databases.entity_access_service.clone(),
            // RunAppAction reads an action's table and writes its row.
            DatabasesSql::new(
                databases.service.clone(),
                databases.entity_access_service.clone(),
                soup_service.clone(),
                Arc::new(ContactsDomainService {
                    repository: DbContactsRepository::new(pool.clone()),
                    notifier: None,
                }),
            ),
        )
    };
    let context = ToolAppsToolContext::new(
        Arc::new(::workspace_apps::domain::service::AppServiceImpl::new(
            ::workspace_apps::outbound::pg_app_repo::PgAppRepo::new(pool.clone()),
            databases.entity_access_service.clone(),
            Arc::new(::workspace_query::WorkspaceQueryImpl::new(
                soup_service.clone(),
            )),
            run_limit,
            app_data(),
        )
        .with_share_requests(share_requests)
        .with_tasks(tasks)),
        databases.entity_access_service.clone(),
    );
    if !app_test_runs_enabled() {
        return context;
    }
    let url = match macro_service_urls::AppTestRunnerUrl::new() {
        Ok(url) => url.to_string(),
        Err(error) => {
            tracing::error!(error = ?error, "app test runner url is unset; TestApp stays off");
            return context;
        }
    };
    // TestApp's own service: the same gates, but every write is the AI's
    // for the person, so a test row never starts the person's row-triggered
    // routines. It saves no versions, so it asks no owner and makes no task.
    let tester_service =
        ::workspace_apps::domain::service::AppServiceImpl::new(
            ::workspace_apps::outbound::pg_app_repo::PgAppRepo::new(pool.clone()),
            databases.entity_access_service.clone(),
            Arc::new(::workspace_query::WorkspaceQueryImpl::new(
                soup_service.clone(),
            )),
            ::workspace_apps::domain::ports::LocalQueryRateLimit::default(),
            ::workspace_apps::domain::app_test::OnBehalfOf::new(
                app_data(),
                bot_id::MACRO_AI_BOT_ID,
            ),
        );
    context.with_testing(Arc::new(::workspace_apps::domain::app_test::AppTester::new(
        Arc::new(tester_service),
        Arc::new(app_data()),
        ::workspace_apps::outbound::chromium_test_runner::ChromiumTestRunner::new(url),
    )))
}

/// Whether this host runs TestApp: `APP_TEST_RUNS_ENABLED` is `true` only
/// on a host with the app test runner container (the Amalgament single
/// host, infra/amalgament/compose.yml). Off, TestApp says test runs are not
/// available here.
fn app_test_runs_enabled() -> bool {
    macro_env_var::maybe_read_env("APP_TEST_RUNS_ENABLED").is_some_and(|value| value == "true")
}

/// The publishing service the tools call: owner reads, publishes and takes
/// down. Visitor-side calls never run in a tool host, so those ports refuse.
pub type ToolPublishingService = ::app_publishing::domain::service::Publishing<
    ::app_publishing::outbound::pg_publication_repo::PgPublicationRepo,
    ::app_publishing::outbound::stored_apps::StoredApps<
        ::workspace_apps::outbound::pg_app_repo::PgAppRepo,
    >,
    ::app_publishing::outbound::no_visitors::NoVisitors,
    ::app_publishing::outbound::no_visitors::NoVisitors,
    ::app_publishing::outbound::no_visitors::NoVisitors,
    ::app_publishing::outbound::system::SystemRandomness,
    ::app_publishing::outbound::system::SystemClock,
    ::customer_domains::domain::service::RepoTeamHosts<
        ::customer_domains::outbound::pg_domain_repo::PgDomainRepo,
    >,
>;

/// Publishing tool context for every AI host.
pub type ToolPublishingToolContext = ::app_publishing::inbound::toolset::PublishingToolContext<
    ToolPublishingService,
    ToolEntityAccessService,
>;

/// Build the publishing tools over the host's pool and access checks.
/// Publishing is on when `PUBLISHED_APPS_ENABLED` is `true`; links use the
/// business's own primary hostname.
pub fn build_publishing_tool_context(
    pool: sqlx::PgPool,
    databases: &ToolDatabasesToolContext,
) -> ToolPublishingToolContext {
    let enabled = macro_env_var::maybe_read_env("PUBLISHED_APPS_ENABLED")
        .is_some_and(|value| value == "true");
    ToolPublishingToolContext::new(
        Arc::new(::app_publishing::domain::service::Publishing::new(
            ::app_publishing::domain::service::PublishingDeps {
                repo: ::app_publishing::outbound::pg_publication_repo::PgPublicationRepo::new(
                    pool.clone(),
                ),
                hosts: ::customer_domains::domain::service::RepoTeamHosts(Arc::new(
                    ::customer_domains::outbound::pg_domain_repo::PgDomainRepo::new(pool.clone()),
                )),
                apps: ::app_publishing::outbound::stored_apps::StoredApps(Arc::new(
                    ::workspace_apps::outbound::pg_app_repo::PgAppRepo::new(pool),
                )),
                data: ::app_publishing::outbound::no_visitors::NoVisitors,
                limits: ::app_publishing::outbound::no_visitors::NoVisitors,
                mailer: ::app_publishing::outbound::no_visitors::NoVisitors,
                rng: ::app_publishing::outbound::system::SystemRandomness,
                clock: ::app_publishing::outbound::system::SystemClock,
            },
            ::app_publishing::domain::service::PublishingConfig { enabled },
        )),
        databases.entity_access_service.clone(),
    )
}

/// The domains service the tools call: connect, check, make primary and
/// remove a business's hostnames, over Cloudflare.
pub type ToolDomainsService = ::customer_domains::domain::service::Domains<
    ::customer_domains::outbound::pg_domain_repo::PgDomainRepo,
    ::customer_domains::outbound::cloudflare_edge::CloudflareEdge,
    ::customer_domains::outbound::dns_over_https::DnsOverHttps,
>;

/// Records at the person's own connected DNS provider, through the
/// deployment's connections provider.
pub type ToolDomainRecords = ::customer_domains::outbound::connected_dns::ConnectedDns<
    ::pipedream_mcp::outbound::pg_connection_repo::PgConnectionRepo,
    ::pipedream_mcp::outbound::provider::ConnectionsClient,
>;

/// Domains tool context for every AI host.
pub type ToolDomainsToolContext = ::customer_domains::inbound::toolset::DomainsToolContext<
    ToolDomainsService,
    ToolEntityAccessService,
    ToolDomainRecords,
>;

/// Build the domain tools. Off (every call says so) unless the
/// `CUSTOMER_DOMAINS_*` settings are all present; see
/// `crates/customer_domains/AGENTS.md`. `connections` reaches the person's
/// connected DNS provider; `None` where no connections provider is set up.
pub fn build_domains_tool_context(
    pool: sqlx::PgPool,
    databases: &ToolDatabasesToolContext,
    connections: Option<Arc<::pipedream_mcp::outbound::provider::ConnectionsClient>>,
) -> anyhow::Result<ToolDomainsToolContext> {
    let (edge, config) = ::customer_domains::outbound::cloudflare_edge::from_env()?;
    let records = ::customer_domains::outbound::connected_dns::ConnectedDns::new(
        Arc::new(
            ::pipedream_mcp::outbound::pg_connection_repo::PgConnectionRepo::new(pool.clone()),
        ),
        connections,
    );
    Ok(ToolDomainsToolContext::new(
        Arc::new(::customer_domains::domain::service::Domains::new(
            ::customer_domains::outbound::pg_domain_repo::PgDomainRepo::new(pool),
            edge,
            ::customer_domains::outbound::dns_over_https::DnsOverHttps::new(
                ::customer_domains::outbound::dns_over_https::RESOLVER,
            )?,
            config,
        )),
        databases.entity_access_service.clone(),
        Arc::new(records),
    ))
}

/// UpdateSharing's way to apps: team access through the app's own update
/// (owner only, as the Share menu), channels through its channel grants. Each
/// call checks the person's access to the app first.
pub struct ToolAppShares(pub ToolAppsToolContext);

impl ToolAppShares {
    async fn receipt<Permission: ::entity_access::domain::models::RequiredPermission>(
        &self,
        request_context: &::ai_toolset::RequestContext,
        app_id: uuid::Uuid,
    ) -> ::ai_toolset::ToolResult<::entity_access::domain::models::EntityAccessReceipt<Permission>>
    {
        use ::entity_access::domain::ports::EntityAccessService as _;
        self.0
            .entity_access_service
            .generate_entity_access_receipt::<Permission>(
                &request_context.user_id,
                None,
                &app_id.to_string(),
                ::model_entity::EntityType::App,
            )
            .await
            .map_err(|error| ::ai_toolset::ToolCallError {
                description: format!(
                    "no app with id {app_id} that you can share was found; only its owner shares an app"
                ),
                internal_error: error.into(),
            })
    }
}

fn app_share_failed(
    error: ::workspace_apps::domain::models::AppError,
) -> ::ai_toolset::ToolCallError {
    ::ai_toolset::ToolCallError {
        description: error.to_string(),
        internal_error: anyhow::Error::new(error),
    }
}

/// The level an app grant gives for a share access; `Off` removes it. An app
/// is used or changed, so comment counts as use.
fn app_share_level(
    access: ::projects::inbound::toolset::ShareAccess,
) -> Option<::workspace_apps::domain::models::DataShareLevel> {
    use ::projects::inbound::toolset::ShareAccess;
    use ::workspace_apps::domain::models::DataShareLevel;
    match access {
        ShareAccess::Off => None,
        ShareAccess::View | ShareAccess::Comment => Some(DataShareLevel::View),
        ShareAccess::Edit => Some(DataShareLevel::Edit),
    }
}

#[async_trait::async_trait]
impl ::projects::inbound::toolset::AppShares for ToolAppShares {
    async fn update_app_sharing(
        &self,
        request_context: &::ai_toolset::RequestContext,
        app_id: uuid::Uuid,
        team: Option<::projects::inbound::toolset::ShareAccess>,
        channels: &[::projects::inbound::toolset::SharingChannel],
    ) -> ::ai_toolset::ToolResult<String> {
        use ::entity_access::domain::models::{EditAccessLevel, OwnerAccessLevel};
        use ::workspace_apps::domain::models::{
            AppSharing, ChannelShare, DataShareLevel, DataShareOutcome, UpdateApp,
        };
        use ::workspace_apps::domain::ports::AppService as _;
        let mut said = Vec::new();
        if let Some(team) = team {
            let (sharing, words) = match app_share_level(team) {
                None => (AppSharing::Private, "only the owner can open it"),
                Some(DataShareLevel::View) => (AppSharing::Team, "the team can use it"),
                Some(DataShareLevel::Edit) => {
                    (AppSharing::TeamEdit, "the team can use and change it")
                }
            };
            let receipt = self
                .receipt::<EditAccessLevel>(request_context, app_id)
                .await?;
            self.0
                .service
                .update(
                    receipt,
                    UpdateApp {
                        sharing: Some(sharing),
                        ..UpdateApp::default()
                    },
                )
                .await
                .map_err(app_share_failed)?;
            said.push(format!("Team access changed: {words}."));
        }
        if !channels.is_empty() {
            let shares: Vec<ChannelShare> = channels
                .iter()
                .map(|channel| ChannelShare {
                    channel_id: channel.channel_id,
                    level: app_share_level(channel.access),
                })
                .collect();
            let receipt = self
                .receipt::<OwnerAccessLevel>(request_context, app_id)
                .await?;
            let sharing = self
                .0
                .service
                .share_with_channels(receipt, shares)
                .await
                .map_err(app_share_failed)?;
            said.push(format!(
                "Changed {} channel grant(s); each person in a shared channel now finds the app in their sidebar.",
                channels.len()
            ));
            let unshared: Vec<String> = sharing
                .shared_data
                .iter()
                .filter(|(_, shared)| matches!(shared.outcome, DataShareOutcome::Skipped { .. }))
                .map(|(_, shared)| shared.name.clone())
                .collect();
            if !unshared.is_empty() {
                said.push(format!(
                    "Not shared with them, so the app cannot load it for them yet: {}. Only each database's owner can share it.",
                    unshared.join(", ")
                ));
            }
        }
        if said.is_empty() {
            said.push("Nothing to change.".to_owned());
        }
        Ok(said.join(" "))
    }
}
