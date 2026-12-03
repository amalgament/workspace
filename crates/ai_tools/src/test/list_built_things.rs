//! ListApps and ListWorkers on a migrated database, over the real apps and
//! workers services and the real access layer, with the two-team fixture
//! `workspace_query` tests with: Alice owns team A and Bob is a member of
//! it; Carol owns team B.
use std::sync::Arc;

use ai_toolset::{AsyncTool, RequestContext, ServiceContext};
use entity_access::domain::service::EntityAccessServiceImpl;
use entity_access::outbound::PgAccessRepository;
use macro_user_id::user_id::MacroUserIdStr;
use sqlx::PgPool;
use uuid::Uuid;
use workspace_apps::domain::models::{
    AppDataError, AppRows, AppSharing, AppSource, CreateApp, OpenableDatabase, RowWrite,
};
use workspace_apps::domain::ports::{AppData, AppService, NoQueryRuns};
use workspace_apps::domain::service::AppServiceImpl;
use workspace_apps::inbound::toolset::{AppsToolContext, ListApps};
use workspace_apps::outbound::pg_app_repo::PgAppRepo;
use workspace_query::{QueryError, QueryResult, QuerySpec, Viewer, WorkspaceQueryService};
use workspace_workers::domain::models::{CreateWorker, WorkerManifest, WorkerSharing};
use workspace_workers::domain::ports::WorkerService;
use workspace_workers::domain::service::WorkerServiceImpl;
use workspace_workers::inbound::toolset::WorkersToolContext;
use workspace_workers::outbound::pg_worker_repo::PgWorkerRepo;

use crate::list_workers::ListWorkers;

type Access = EntityAccessServiceImpl<PgAccessRepository>;

/// Listing runs no query.
struct NoQueries;

impl WorkspaceQueryService for NoQueries {
    async fn run(&self, _: &Viewer, _: &QuerySpec) -> Result<QueryResult, QueryError> {
        Err(QueryError::Invalid(
            "no queries run in this test".to_owned(),
        ))
    }
}

/// Nothing saved here declares a database, so nobody needs to open one.
struct NoDatabases;

impl AppData for NoDatabases {
    async fn openable_databases(
        &self,
        _: &MacroUserIdStr<'static>,
    ) -> Result<Vec<OpenableDatabase>, rootcause::Report> {
        Ok(Vec::new())
    }

    async fn read_rows(
        &self,
        _: &MacroUserIdStr<'static>,
        _: Uuid,
        _: &[Uuid],
        _: &str,
    ) -> Result<AppRows, AppDataError> {
        Err(AppDataError::Refused(
            "no rows are read in this test".to_owned(),
        ))
    }

    async fn write_row(
        &self,
        _: &MacroUserIdStr<'static>,
        _: Option<bot_id::BotId>,
        _: Uuid,
        _: RowWrite,
    ) -> Result<Option<Uuid>, AppDataError> {
        Err(AppDataError::Refused(
            "no rows are written in this test".to_owned(),
        ))
    }
}

fn user(name: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email(&format!("{name}@test.com")).unwrap()
}

fn access(pool: &PgPool) -> Arc<Access> {
    Arc::new(EntityAccessServiceImpl::new(PgAccessRepository::new(
        pool.clone(),
    )))
}

#[sqlx::test(
    migrations = "../macro_db_client/migrations",
    fixtures(path = "../../../workspace_query/fixtures", scripts("workspace"))
)]
async fn list_workers_shows_each_caller_only_what_they_can_open(pool: PgPool) {
    let access = access(&pool);
    let service = Arc::new(WorkerServiceImpl::new(
        PgWorkerRepo::new(pool.clone()),
        access.clone(),
        NoDatabases,
    ));
    let create = |name: &str, sharing| CreateWorker {
        name: name.to_owned(),
        source: "export async function main() { return 1; }".to_owned(),
        manifest: WorkerManifest::default(),
        sharing: Some(sharing),
        note: None,
    };
    for (owner, name, sharing) in [
        ("alice", "alice private sync", WorkerSharing::Private),
        ("alice", "team A sync", WorkerSharing::Team),
        ("carol", "carol private sync", WorkerSharing::Private),
        ("carol", "team B sync", WorkerSharing::Team),
    ] {
        service
            .create(user(owner), create(name, sharing))
            .await
            .expect("the worker is saved");
    }
    let context = WorkersToolContext::new(service, access);
    let list = |caller: &'static str, name_contains: Option<&'static str>| {
        let context = context.clone();
        async move {
            let listed = ListWorkers {
                name_contains: name_contains.map(str::to_owned),
            }
            .call(ServiceContext(context), RequestContext::new(user(caller)))
            .await
            .expect("listing never refuses a signed-in caller");
            assert_eq!(listed.total, listed.workers.len());
            let mut names: Vec<(String, String)> = listed
                .workers
                .into_iter()
                .map(|worker| (worker.name, worker.access))
                .collect();
            names.sort();
            names
        }
    };
    let named = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(name, access)| ((*name).to_owned(), (*access).to_owned()))
            .collect()
    };

    // The owner sees her own, private and shared.
    assert_eq!(
        list("alice", None).await,
        named(&[("alice private sync", "owner"), ("team A sync", "owner")])
    );
    // A teammate sees only what was shared with the team.
    let bob = list("bob", None).await;
    assert_eq!(bob.len(), 1, "{bob:?}");
    assert_eq!(bob[0].0, "team A sync");
    assert_ne!(bob[0].1, "owner");
    // Another team sees none of team A's, shared or not.
    assert_eq!(
        list("carol", None).await,
        named(&[("carol private sync", "owner"), ("team B sync", "owner")])
    );
    // The name filter narrows the caller's own list and reaches no further.
    assert_eq!(
        list("alice", Some("TEAM")).await,
        named(&[("team A sync", "owner")])
    );
    assert_eq!(list("bob", Some("private")).await, named(&[]));
}

#[sqlx::test(
    migrations = "../macro_db_client/migrations",
    fixtures(path = "../../../workspace_query/fixtures", scripts("workspace"))
)]
async fn list_apps_shows_each_caller_only_what_they_can_open(pool: PgPool) {
    let access = access(&pool);
    let service = Arc::new(AppServiceImpl::new(
        PgAppRepo::new(pool.clone()),
        access.clone(),
        Arc::new(NoQueries),
        NoQueryRuns,
        NoDatabases,
    ));
    let create = |name: &str, sharing| CreateApp {
        name: name.to_owned(),
        source: AppSource {
            html: "<p>Hello</p>".to_owned(),
            css: String::new(),
            js: String::new(),
        },
        queries: Vec::new(),
        manifest: Default::default(),
        sharing: Some(sharing),
        note: None,
    };
    for (owner, name, sharing) in [
        ("alice", "alice private board", AppSharing::Private),
        ("alice", "team A board", AppSharing::Team),
        ("carol", "carol private board", AppSharing::Private),
        ("carol", "team B board", AppSharing::Team),
    ] {
        service
            .create(user(owner), create(name, sharing))
            .await
            .expect("the app is saved");
    }
    let context = AppsToolContext::new(service, access);
    let list = |caller: &'static str, name_contains: Option<&'static str>| {
        let context = context.clone();
        async move {
            let listed = ListApps {
                name_contains: name_contains.map(str::to_owned),
            }
            .call(ServiceContext(context), RequestContext::new(user(caller)))
            .await
            .expect("listing never refuses a signed-in caller");
            assert_eq!(listed.total, listed.apps.len());
            let mut names: Vec<(String, String)> = listed
                .apps
                .into_iter()
                .map(|app| (app.name, app.access))
                .collect();
            names.sort();
            names
        }
    };
    let named = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(name, access)| ((*name).to_owned(), (*access).to_owned()))
            .collect()
    };

    assert_eq!(
        list("alice", None).await,
        named(&[("alice private board", "owner"), ("team A board", "owner")])
    );
    let bob = list("bob", None).await;
    assert_eq!(bob.len(), 1, "{bob:?}");
    assert_eq!(bob[0].0, "team A board");
    assert_ne!(bob[0].1, "owner");
    assert_eq!(
        list("carol", None).await,
        named(&[("carol private board", "owner"), ("team B board", "owner")])
    );
    assert_eq!(
        list("alice", Some("TEAM")).await,
        named(&[("team A board", "owner")])
    );
    assert_eq!(list("bob", Some("private")).await, named(&[]));
}
