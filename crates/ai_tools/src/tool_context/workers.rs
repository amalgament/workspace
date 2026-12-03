//! The workspace data workers reach, shared by the hosts that run them:
//! the same row path apps use, over the host's databases and Soup.
use super::*;

/// Row reads and writes for worker runs, and the manifest check on save.
pub type ToolWorkersData = ::workspace_apps::outbound::databases_app_data::DatabasesAppData<
    ToolDatabasesService,
    ToolEntityAccessService,
    ToolSoupService,
    ToolContactsService,
>;

/// Build the workers' data port over the host's pool, databases and Soup.
pub fn build_workers_data(
    pool: sqlx::PgPool,
    databases: &ToolDatabasesToolContext,
    soup_service: Arc<ToolSoupService>,
) -> ToolWorkersData {
    ::workspace_apps::outbound::databases_app_data::DatabasesAppData::new(
        databases.service.clone(),
        databases.entity_access_service.clone(),
        DatabasesSql::new(
            databases.service.clone(),
            databases.entity_access_service.clone(),
            soup_service,
            Arc::new(ContactsDomainService {
                repository: DbContactsRepository::new(pool),
                notifier: None,
            }),
        ),
    )
}

/// The team's CRM as worker runs and saved manifests reach it: the same
/// pipeline workflows, do-not-contact store and access checks the
/// CRM tools use, written as the person a run acts for.
pub fn build_worker_crm(
    pool: sqlx::PgPool,
    databases: &ToolDatabasesToolContext,
    pipelines: &ToolPipelineToolContext,
) -> Arc<dyn ::workspace_workers::domain::run::ports::WorkerCrm> {
    Arc::new(::crm::domain::feed::CrmFeedServiceImpl::new(
        ::crm::outbound::feed::PgFeedRepo::new(pool.clone()),
        ::crm::outbound::dnd::PgDndRepo::new(pool),
        databases.entity_access_service.clone(),
        pipelines.service.clone(),
    ))
}

/// The CRM feed service: what apps that run on their own write, and the
/// review items they leave for a person.
pub type ToolCrmFeed = ::crm::domain::feed::CrmFeedServiceImpl<
    ::crm::outbound::feed::PgFeedRepo,
    ::crm::outbound::dnd::PgDndRepo,
    ToolEntityAccessService,
    ToolPipelineWorkflows,
>;

/// Tool context for listing and answering CRM review items.
pub type ToolCrmReviewToolContext =
    ::crm::inbound::toolset::reviews::CrmReviewToolContext<ToolCrmFeed>;

/// Build the review tools over the same feed service worker runs write
/// through.
pub fn build_crm_review_tool_context(
    pool: sqlx::PgPool,
    databases: &ToolDatabasesToolContext,
    pipelines: &ToolPipelineToolContext,
) -> ToolCrmReviewToolContext {
    ::crm::inbound::toolset::reviews::CrmReviewToolContext {
        service: Arc::new(::crm::domain::feed::CrmFeedServiceImpl::new(
            ::crm::outbound::feed::PgFeedRepo::new(pool.clone()),
            ::crm::outbound::dnd::PgDndRepo::new(pool),
            databases.entity_access_service.clone(),
            pipelines.service.clone(),
        )),
    }
}

/// The workers service the tools call.
pub type ToolWorkersService = ::workspace_workers::domain::service::WorkerServiceImpl<
    ::workspace_workers::outbound::pg_worker_repo::PgWorkerRepo,
    ToolEntityAccessService,
    // A saved manifest is checked against what the saver can open.
    ToolWorkersData,
>;

/// Workers tool context for in-workspace agents: runs record as manual.
pub type ToolWorkersToolContext = ::workspace_workers::inbound::toolset::WorkersToolContext<
    ToolWorkersService,
    ToolEntityAccessService,
    ::workspace_workers::inbound::toolset::AgentRuns,
>;

/// Workers tool context for the public MCP: runs record as MCP runs.
pub type ToolMcpWorkersToolContext = ::workspace_workers::inbound::toolset::WorkersToolContext<
    ToolWorkersService,
    ToolEntityAccessService,
    ::workspace_workers::inbound::toolset::McpRuns,
>;

impl FromRef<ToolServiceContext> for ToolMcpWorkersToolContext {
    fn from_ref(context: &ToolServiceContext) -> Self {
        context
            .workers_tool_context
            .clone()
            .with_origin::<::workspace_workers::inbound::toolset::McpRuns>()
    }
}

/// Build the workers tools over the host's pool and access checks. Runs
/// link to their version's code in the web app at `app_origin`.
pub fn build_workers_tool_context(
    pool: sqlx::PgPool,
    databases: &ToolDatabasesToolContext,
    soup_service: Arc<ToolSoupService>,
    crm: Arc<dyn ::workspace_workers::domain::run::ports::WorkerCrm>,
    app_origin: Option<String>,
) -> ToolWorkersToolContext {
    let context = ToolWorkersToolContext::new(
        Arc::new(
            ::workspace_workers::domain::service::WorkerServiceImpl::new(
                ::workspace_workers::outbound::pg_worker_repo::PgWorkerRepo::new(pool.clone()),
                databases.entity_access_service.clone(),
                build_workers_data(pool.clone(), databases, soup_service),
            )
            // A saved manifest's custom connections must be the team's.
            .with_connections(Arc::new(
                ::custom_connections::domain::fetch::RepoConnectionTeams(
                    ::custom_connections::outbound::pg_connection_repo::PgConnectionRepo::new(pool),
                ),
            ))
            // A saved manifest's pipelines must be ones the saver may change.
            .with_crm(crm),
        ),
        databases.entity_access_service.clone(),
    );
    match app_origin {
        Some(origin) => context.with_app_origin(origin),
        None => context,
    }
}
