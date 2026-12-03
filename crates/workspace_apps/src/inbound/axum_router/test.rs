//! The apps API end to end on a migrated database: real access
//! checks, the real repository, and app queries through the real Soup
//! repository, over the two-team fixture `workspace_query` tests with.
//! Alice and Bob share team A; Carol is on team B.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use call::domain::ports::NoOpCallRecordQueryService;
use channels::domain::list_service::ChannelListServiceImpl;
use channels::outbound::pg_channels_repo::PgChannelsRepo;
use crm::domain::service::NoOpCrmService;
use email::domain::models::{EmailErr, EnrichedEmailThreadPreview, GetEmailsRequest};
use email::domain::ports::EmailPreviewServiceReadOnly;
use entity_access::domain::service::EntityAccessServiceImpl;
use entity_access::outbound::PgAccessRepository;
use foreign_entity::domain::service::ForeignEntityServiceImpl;
use foreign_entity::outbound::pg_foreign_entity_repo::PgForeignEntityRepo;
use frecency::domain::services::FrecencyQueryServiceImpl;
use frecency::outbound::postgres::FrecencyPgStorage;
use github_pull_requests::domain::service::GithubPullRequestServiceImpl;
use github_pull_requests::outbound::pg_github_pull_request_repo::PgGithubPullRequestRepo;
use macro_authorization::{
    InternalAuthConfig, JwtValidator, MacroAuthorizationError, MacroAuthorizationServiceImpl,
    NoBotAuthorizer, NoUserApiKeyAuthorizer, ValidatedIdentity,
};
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use models_pagination::{PaginateOn, PaginatedCursor, SimpleSortMethod};
use rootcause::Report;
use serde_json::{Value, json};
use soup::domain::service::SoupImpl;
use soup::outbound::pg_soup_repo::PgSoupRepo;
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;
use workspace_query::WorkspaceQueryImpl;

use super::*;
use crate::domain::service::AppServiceImpl;
use crate::outbound::pg_app_repo::PgAppRepo;

/// Accepts the bearer tokens `alice`, `bob` and `carol`.
#[derive(Clone, Copy)]
struct Tokens;

impl JwtValidator for Tokens {
    fn validate_credential(
        &self,
        jwt: &str,
    ) -> Result<macro_authorization::ValidatedCredential, Report<MacroAuthorizationError>> {
        if !["alice", "bob", "carol"].contains(&jwt) {
            return Err(Report::new(MacroAuthorizationError::InvalidCredentials));
        }
        Ok(macro_authorization::ValidatedCredential {
            origin: macro_authorization::CredentialOrigin::Session,
            identity: ValidatedIdentity {
                agent_id: None,
                user_id: format!("macro|{jwt}@test.com"),
                fusion_user_id: format!("fusion-{jwt}"),
                organization_id: None,
                permissions: None,
                agent_via: None,
                routine_id: None,
                routine_run_id: None,
            },
        })
    }
}

struct NoEmail;

impl EmailPreviewServiceReadOnly for NoEmail {
    async fn get_email_thread_previews(
        &self,
        _req: GetEmailsRequest,
    ) -> Result<PaginatedCursor<EnrichedEmailThreadPreview, Uuid, SimpleSortMethod, ()>, EmailErr>
    {
        Ok(Option::<EnrichedEmailThreadPreview>::None
            .into_iter()
            .paginate_on(0, SimpleSortMethod::CreatedAt)
            .into_page())
    }
}

/// Five query runs per viewer per app, counted in memory.
#[derive(Default)]
struct FiveRunsEach(std::sync::Mutex<std::collections::HashMap<(String, Uuid), u32>>);

impl crate::domain::ports::QueryRateLimit for FiveRunsEach {
    async fn admit(
        &self,
        viewer: &macro_user_id::user_id::MacroUserIdStr<'_>,
        app: Uuid,
    ) -> Result<bool, Report> {
        let mut runs = self.0.lock().unwrap();
        let count = runs.entry((viewer.as_ref().to_owned(), app)).or_default();
        *count += 1;
        Ok(*count <= 5)
    }
}

/// Alice's one database, "Client intake", with one table.
const INTAKE_DB: Uuid = Uuid::from_u128(0x0dbd_0000_0000_0000_0000_0000_0000_0001);
const INTAKE_TABLE: Uuid = Uuid::from_u128(0x0dbd_0000_0000_0000_0000_0000_0000_0002);
const NAME_COLUMN: Uuid = Uuid::from_u128(0x0dbd_0000_0000_0000_0000_0000_0000_00c1);
const OTHER_TABLE: Uuid = Uuid::from_u128(0x0dbd_0000_0000_0000_0000_0000_0000_0003);
/// Bob's database; Alice can open it but not share it.
const LEADS_DB: Uuid = Uuid::from_u128(0x0dbd_0000_0000_0000_0000_0000_0000_0004);
const LEADS_TABLE: Uuid = Uuid::from_u128(0x0dbd_0000_0000_0000_0000_0000_0000_0005);
/// The fixture's "Team A deals": Alice's, shared with team A at view.
const DEALS_DB: Uuid = Uuid::from_u128(0xdb00_0000_0000_0000_0000_0000_0000_000a);
const DEALS_TABLE: Uuid = Uuid::from_u128(0x7a00_0000_0000_0000_0000_0000_0000_000a);
/// The fixture's "Team B deals": Carol's, on another team.
const CAROLS_DB: Uuid = Uuid::from_u128(0xdb00_0000_0000_0000_0000_0000_0000_000b);
const CAROLS_TABLE: Uuid = Uuid::from_u128(0x7a00_0000_0000_0000_0000_0000_0000_000b);
/// Alice and Bob's team in the fixture.
const TEAM_A: Uuid = Uuid::from_u128(0xa000_0000_0000_0000_0000_0000_0000_000a);
const ALICE: &str = "macro|alice@test.com";
const BOB: &str = "macro|bob@test.com";

/// A row that only names the cell shape it was served in.
fn shape_row(shape: &str) -> serde_json::Map<String, Value> {
    serde_json::Map::from_iter([("shape".to_owned(), Value::from(shape))])
}

fn openable(id: Uuid, name: &str, table: Uuid) -> crate::domain::models::OpenableDatabase {
    crate::domain::models::OpenableDatabase {
        id,
        name: name.to_owned(),
        table_ids: vec![table],
    }
}

/// Alice can open the intake database and Bob's leads; Bob can open his
/// leads and Alice's deals; Carol can open none. Reads and writes echo who
/// asked and what they reached, so tests see what the service passed on.
/// Sharing writes the team's grant as the databases service would, only
/// for the database's owner in `database_entities`.
struct AliceOpensIntake(PgPool);

impl crate::domain::ports::AppData for AliceOpensIntake {
    async fn openable_databases(
        &self,
        user: &macro_user_id::user_id::MacroUserIdStr<'static>,
    ) -> Result<Vec<crate::domain::models::OpenableDatabase>, Report> {
        Ok(match user.as_ref() {
            ALICE => vec![
                openable(INTAKE_DB, "Client intake", INTAKE_TABLE),
                openable(LEADS_DB, "Leads", LEADS_TABLE),
                openable(CAROLS_DB, "Team B deals", CAROLS_TABLE),
            ],
            BOB => vec![
                openable(LEADS_DB, "Leads", LEADS_TABLE),
                openable(DEALS_DB, "Team A deals", DEALS_TABLE),
            ],
            _ => Vec::new(),
        })
    }

    async fn read_rows(
        &self,
        user: &macro_user_id::user_id::MacroUserIdStr<'static>,
        _database: Uuid,
        tables: &[Uuid],
        _sql: &str,
    ) -> Result<crate::domain::models::AppRows, crate::domain::models::AppDataError> {
        Ok(crate::domain::models::AppRows {
            column_info: Vec::new(),
            columns: tables.iter().map(Uuid::to_string).collect(),
            row_ids: vec![user.as_ref().to_owned()],
            // Each shape says which it is, so a test sees the one served.
            rows: vec![shape_row("labeled")],
            raw_rows: vec![shape_row("raw")],
        })
    }

    async fn write_row(
        &self,
        user: &macro_user_id::user_id::MacroUserIdStr<'static>,
        acting_bot: Option<bot_id::BotId>,
        _database: Uuid,
        write: crate::domain::models::RowWrite,
    ) -> Result<Option<Uuid>, crate::domain::models::AppDataError> {
        let cells = match &write {
            crate::domain::models::RowWrite::Add { cells, .. }
            | crate::domain::models::RowWrite::Update { cells, .. } => cells.clone(),
        };
        for cell in &cells {
            if let models_databases::CellValue::Text(text) = &cell.value {
                WRITTEN_BY
                    .lock()
                    .expect("lock")
                    .push((text.clone(), acting_bot));
            }
        }
        for cell in cells {
            if let models_databases::CellValue::Text(text) = cell.value {
                WRITTEN
                    .lock()
                    .expect("lock")
                    .push((user.as_ref().to_owned(), text));
            }
        }
        Ok(match write {
            crate::domain::models::RowWrite::Add { table_id, .. } => Some(table_id),
            crate::domain::models::RowWrite::Update { .. } => None,
        })
    }

    async fn sample_tables(
        &self,
        _user: &macro_user_id::user_id::MacroUserIdStr<'static>,
        tables: &[(Uuid, Uuid)],
        _labeled: bool,
    ) -> Result<Vec<crate::domain::models::TableSample>, crate::domain::models::AppDataError>
    {
        // Every table has one text column, Name.
        Ok(tables
            .iter()
            .map(|(database, table)| crate::domain::models::TableSample {
                database_id: *database,
                table_id: *table,
                sql_name: "T".to_owned(),
                columns: vec![crate::domain::models::SampledColumn {
                    id: NAME_COLUMN,
                    name: "Name".to_owned(),
                    kind: "text".to_owned(),
                    multi: false,
                    options: Vec::new(),
                }],
                sample_row: None,
                error: None,
            })
            .collect())
    }

    async fn can_edit_database(
        &self,
        user: &macro_user_id::user_id::MacroUserIdStr<'static>,
        database: Uuid,
    ) -> Result<bool, crate::domain::models::AppDataError> {
        let owns = matches!(
            (user.as_ref(), database),
            (ALICE, INTAKE_DB) | (BOB, LEADS_DB)
        );
        let granted: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM entity_access WHERE entity_id = $1
               AND entity_type = 'database' AND source_type = 'user' AND source_id = $2
               AND access_level IN ('edit', 'owner'))",
        )
        .bind(database)
        .bind(user.as_ref())
        .fetch_one(&self.0)
        .await
        .unwrap();
        Ok(owns || granted)
    }

    async fn share_database_with_team(
        &self,
        user: &macro_user_id::user_id::MacroUserIdStr<'static>,
        database: Uuid,
        level: crate::domain::models::DataShareLevel,
    ) -> Result<(), crate::domain::models::DataShareSkip> {
        let owner: Option<String> =
            sqlx::query_scalar("SELECT user_id FROM database_entities WHERE database_id = $1")
                .bind(database)
                .fetch_optional(&self.0)
                .await
                .unwrap();
        match owner {
            None => return Err(crate::domain::models::DataShareSkip::Unavailable),
            Some(owner) if owner != user.as_ref() => {
                return Err(crate::domain::models::DataShareSkip::NotOwner);
            }
            Some(_) => {}
        }
        sqlx::query(
            "DELETE FROM entity_access WHERE entity_id = $1 AND entity_type = 'database'
               AND source_type = 'team' AND source_id = $2 AND granted_from_project_id IS NULL",
        )
        .bind(database)
        .bind(TEAM_A.to_string())
        .execute(&self.0)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level)
             VALUES ($1, 'database', $2, 'team', $3::\"AccessLevel\")",
        )
        .bind(database)
        .bind(TEAM_A.to_string())
        .bind(level.access_level().to_string())
        .execute(&self.0)
        .await
        .unwrap();
        Ok(())
    }
}

/// The owners asked to share a database, in order.
#[derive(Clone, Default)]
struct AskedOwners(Arc<std::sync::Mutex<Vec<crate::domain::models::DataShareRequest>>>);

impl AskedOwners {
    fn asked(&self) -> Vec<(String, Uuid, crate::domain::models::DataShareLevel)> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|request| (request.owner.as_ref().to_owned(), request.database_id, request.level))
            .collect()
    }
}

impl crate::domain::ports::DataShareRequests for AskedOwners {
    async fn ask_owner(
        &self,
        request: crate::domain::models::DataShareRequest,
    ) -> Result<bool, Report> {
        // As the notification store does: one notification per request id.
        let mut asked = self.0.lock().unwrap();
        if !asked.iter().any(|old| old.request_id == request.request_id) {
            asked.push(request);
        }
        Ok(true)
    }
}

/// The intake database (Alice's) and the leads database (Bob's), as the
/// databases service stores who owns them.
async fn seed_databases(pool: &PgPool) {
    for (id, name, owner) in [(INTAKE_DB, "Client intake", ALICE), (LEADS_DB, "Leads", BOB)] {
        sqlx::query("INSERT INTO databases (id) VALUES ($1)")
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO database_entities (database_id, name, user_id) VALUES ($1, $2, $3)")
            .bind(id)
            .bind(name)
            .bind(owner)
            .execute(pool)
            .await
            .unwrap();
    }
}

/// Give `user` a direct `level` grant on `database`.
async fn grant(pool: &PgPool, database: Uuid, user: &str, level: &str) {
    sqlx::query(
        "INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level)
         VALUES ($1, 'database', $2, 'user', $3::\"AccessLevel\")",
    )
    .bind(database)
    .bind(user)
    .bind(level)
    .execute(pool)
    .await
    .unwrap();
}

/// The level of team A's direct grant on `database`, if any.
async fn team_grant(pool: &PgPool, database: Uuid) -> Option<String> {
    sqlx::query_scalar(
        "SELECT access_level::text FROM entity_access WHERE entity_id = $1
           AND entity_type = 'database' AND source_type = 'team' AND source_id = $2
           AND granted_from_project_id IS NULL",
    )
    .bind(database)
    .bind(TEAM_A.to_string())
    .fetch_optional(pool)
    .await
    .unwrap()
}

fn app(pool: &PgPool) -> axum::Router {
    app_asking(pool, AskedOwners::default())
}

/// Every text cell written, with who wrote it, so a test can see whose
/// identity an action stamped.
static WRITTEN: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// The agent each row write was recorded as, by the row's first text cell.
static WRITTEN_BY: std::sync::Mutex<Vec<(String, Option<bot_id::BotId>)>> =
    std::sync::Mutex::new(Vec::new());

/// Creates every task as `task-<title>`, so a test sees what it was given.
struct NamedTasks;

impl crate::domain::ports::AppTasks for NamedTasks {
    async fn create_task(
        &self,
        user: &macro_user_id::user_id::MacroUserIdStr<'static>,
        task: crate::domain::models::NewAppTask,
    ) -> Result<String, crate::domain::models::AppDataError> {
        Ok(format!(
            "{}:{}:{}:{}",
            user.as_ref(),
            task.title,
            task.team_id.is_some(),
            task.acting_bot.map(|bot| bot.to_string()).unwrap_or_default()
        ))
    }
}

/// The router, asking owners through `asked`.
/// The apps service the router serves, over the test database.
fn apps_service(
    pool: &PgPool,
    asked: AskedOwners,
) -> (
    Arc<impl AppService>,
    Arc<EntityAccessServiceImpl<PgAccessRepository>>,
) {
    let soup = SoupImpl::new(
        PgSoupRepo::new(readonly_pool::ReadOnlyPool(pool.clone())),
        FrecencyQueryServiceImpl::new(FrecencyPgStorage::new(pool.clone())),
        NoEmail,
        ChannelListServiceImpl::new(
            PgChannelsRepo::new(pool.clone()),
            PgChannelsRepo::new(pool.clone()),
            FrecencyPgStorage::new(pool.clone()),
        ),
        NoOpCallRecordQueryService,
        NoOpCrmService,
        GithubPullRequestServiceImpl::new(
            ForeignEntityServiceImpl::new(PgForeignEntityRepo::new(pool.clone())),
            PgGithubPullRequestRepo::new(pool.clone()),
        ),
    );
    let access = Arc::new(EntityAccessServiceImpl::new(PgAccessRepository::new(
        pool.clone(),
    )));
    let service = Arc::new(AppServiceImpl::new(
        PgAppRepo::new(pool.clone()),
        access.clone(),
        Arc::new(WorkspaceQueryImpl::new(soup)),
        FiveRunsEach::default(),
        AliceOpensIntake(pool.clone()),
    )
    .with_share_requests(asked)
    .with_tasks(NamedTasks));
    (service, access)
}


fn app_asking(pool: &PgPool, asked: AskedOwners) -> axum::Router {
    let (service, access) = apps_service(pool, asked);
    let authorization = MacroAuthorizationState::new(Arc::new(MacroAuthorizationServiceImpl::new(
        Tokens,
        InternalAuthConfig {
            api_key: "apps-router-internal-key".to_string(),
            default_user_id: None,
        },
        NoBotAuthorizer,
        NoUserApiKeyAuthorizer,
    )));
    Router::new().nest(
        "/apps",
        apps_router(AppsRouterState::new(service, access, authorization)),
    )
}

async fn call(
    app: &axum::Router,
    method: Method,
    path: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    let request = match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, body)
}

fn titles(result: &Value) -> Vec<String> {
    let mut titles: Vec<String> = result["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| record["title"].as_str().unwrap().to_owned())
        .collect();
    titles.sort();
    titles
}

/// Alice makes a team app with one query listing tasks.
async fn team_app(app: &axum::Router) -> String {
    let (status, created) = call(
        app,
        Method::POST,
        "/apps",
        "alice",
        Some(json!({
            "name": "Task board",
            "sharing": "team",
            "source": {"html": "<p>one</p>", "css": "", "js": ""},
            "queries": [{
                "name": "tasks",
                "query": {"source": {"kind": "tasks"}, "query": {"kind": "list", "limit": 20}},
            }],
            "manifest": {"tasks": true},
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["version"], 1);
    created["id"].as_str().unwrap().to_owned()
}

/// `who` allows the app's version `version`.
async fn allow(app: &axum::Router, id: &str, who: &str, version: i32) -> (StatusCode, Value) {
    call(
        app,
        Method::POST,
        &format!("/apps/{id}/consent"),
        who,
        Some(json!({"version": version})),
    )
    .await
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn an_app_query_reads_only_what_its_viewer_may_open(pool: PgPool) {
    let app = app(&pool);
    let id = team_app(&app).await;
    let path = format!("/apps/{id}/queries/tasks");
    assert_eq!(allow(&app, &id, "bob", 1).await.0, StatusCode::OK);

    let (alice_status, alice) = call(&app, Method::POST, &path, "alice", None).await;
    let (bob_status, bob) = call(&app, Method::POST, &path, "bob", None).await;
    let (carol_status, _) = call(&app, Method::POST, &path, "carol", None).await;
    let (missing, missing_body) = call(
        &app,
        Method::POST,
        &format!("/apps/{id}/queries/someoneElses"),
        "bob",
        None,
    )
    .await;

    assert_eq!(alice_status, StatusCode::OK);
    assert_eq!(
        titles(&alice),
        vec!["alice old task", "alice task", "team A task"]
    );
    // The same app, opened by Bob, lists Bob's tasks and never Alice's.
    assert_eq!(bob_status, StatusCode::OK);
    assert_eq!(titles(&bob), vec!["bob private task", "team A task"]);
    assert_eq!(carol_status, StatusCode::UNAUTHORIZED);
    // An app can only run the queries it stores.
    assert_eq!(missing, StatusCode::NOT_FOUND);
    assert_eq!(missing_body["code"], "not_found");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn bridge_methods_require_manifest_consent_and_server_limit(pool: PgPool) {
    let app = app(&pool);
    let id = team_app(&app).await;
    let path = format!("/apps/{id}/bridge/authorize");
    let authorize = |who, method| call(&app, Method::POST, &path, who, Some(json!(method)));

    let (unconsented, _) = authorize("bob", "listTasks").await;
    assert_eq!(unconsented, StatusCode::FORBIDDEN);
    assert_eq!(allow(&app, &id, "bob", 1).await.0, StatusCode::OK);
    let (undeclared, _) = authorize("bob", "listContacts").await;
    assert_eq!(undeclared, StatusCode::FORBIDDEN);
    let (other_team, _) = authorize("carol", "listTasks").await;
    assert_eq!(other_team, StatusCode::UNAUTHORIZED);
    // The first two denied calls still consume the viewer's five-run budget.
    for _ in 0..3 {
        assert_eq!(authorize("bob", "listTasks").await.0, StatusCode::OK);
    }
    assert_eq!(
        authorize("bob", "listTasks").await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn another_team_never_opens_the_app_even_with_a_grant(pool: PgPool) {
    let app = app(&pool);
    let id = team_app(&app).await;
    sqlx::query(
        "INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level)
         VALUES ($1::uuid, 'app', 'macro|carol@test.com', 'user', 'view')",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .unwrap();

    let (open, body) = call(&app, Method::GET, &format!("/apps/{id}"), "carol", None).await;
    let (query, _) = call(
        &app,
        Method::POST,
        &format!("/apps/{id}/queries/tasks"),
        "carol",
        None,
    )
    .await;
    let (_, listed) = call(&app, Method::GET, "/apps", "carol", None).await;

    assert_eq!(open, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "other_team");
    assert_eq!(query, StatusCode::FORBIDDEN);
    assert_eq!(listed, json!([]));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn each_edit_is_a_version_and_restore_brings_one_back(pool: PgPool) {
    let app = app(&pool);
    let id = team_app(&app).await;
    let path = format!("/apps/{id}");

    let (viewer_edit, _) = call(
        &app,
        Method::PATCH,
        &path,
        "bob",
        Some(json!({"source": {"html": "<p>bob</p>"}})),
    )
    .await;
    let (edit, edited) = call(
        &app,
        Method::PATCH,
        &path,
        "alice",
        Some(json!({
            "source": {"html": "<p>two</p>", "css": "p { color: green; }", "js": ""},
            "note": "Make it green",
            "baseVersion": 1,
        })),
    )
    .await;
    let (stale, stale_body) = call(
        &app,
        Method::PATCH,
        &path,
        "alice",
        Some(json!({"source": {"html": "<p>late</p>"}, "baseVersion": 1})),
    )
    .await;
    let (restore, restored) = call(
        &app,
        Method::POST,
        &format!("{path}/restore"),
        "alice",
        Some(json!({"version": 1})),
    )
    .await;
    let (_, versions) = call(&app, Method::GET, &format!("{path}/versions"), "bob", None).await;
    let (_, opened) = call(&app, Method::GET, &path, "bob", None).await;

    assert_eq!(viewer_edit, StatusCode::UNAUTHORIZED);
    assert_eq!(edit, StatusCode::OK);
    assert_eq!(edited["version"], 2);
    assert_eq!(edited["source"]["css"], "p { color: green; }");
    // The queries carry over when an edit leaves them out.
    assert_eq!(edited["queries"][0]["name"], "tasks");
    assert_eq!(stale, StatusCode::CONFLICT);
    assert_eq!(stale_body["code"], "stale");
    assert_eq!(restore, StatusCode::OK);
    assert_eq!(restored["version"], 3);
    assert_eq!(restored["source"]["html"], "<p>one</p>");
    let notes: Vec<&str> = versions
        .as_array()
        .unwrap()
        .iter()
        .map(|version| version["note"].as_str().unwrap())
        .collect();
    assert_eq!(
        notes,
        vec!["Restored version 1", "Make it green", "Created"]
    );
    assert_eq!(versions[0]["current"], true);
    assert_eq!(opened["access"], "view");
    assert_eq!(opened["source"]["html"], "<p>one</p>");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_private_app_is_its_owners_alone(pool: PgPool) {
    let app = app(&pool);
    let id = team_app(&app).await;
    let path = format!("/apps/{id}");

    let (unshare, _) = call(
        &app,
        Method::PATCH,
        &path,
        "alice",
        Some(json!({"sharing": "private"})),
    )
    .await;
    let (bob_open, _) = call(&app, Method::GET, &path, "bob", None).await;
    let (bob_query, _) = call(
        &app,
        Method::POST,
        &format!("{path}/queries/tasks"),
        "bob",
        None,
    )
    .await;
    let (bob_delete, _) = call(&app, Method::DELETE, &path, "bob", None).await;
    let (delete, _) = call(&app, Method::DELETE, &path, "alice", None).await;
    let (gone, _) = call(&app, Method::GET, &path, "alice", None).await;

    assert_eq!(unshare, StatusCode::OK);
    assert_eq!(bob_open, StatusCode::UNAUTHORIZED);
    assert_eq!(bob_query, StatusCode::UNAUTHORIZED);
    assert_eq!(bob_delete, StatusCode::UNAUTHORIZED);
    assert_eq!(delete, StatusCode::NO_CONTENT);
    assert_eq!(gone, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_private_app_shared_in_a_direct_message_reaches_that_teammate_alone(pool: PgPool) {
    use entity_access::domain::models::{OwnerAccessLevel, ViewAccessLevel};
    use entity_access::domain::ports::EntityAccessService as _;
    use macro_user_id::user_id::MacroUserIdStr;
    use model_entity::EntityType;

    use crate::domain::models::{ChannelShare, DataShareLevel};

    // A teammate no other test uses: channel memberships are cached per
    // user for a few seconds across the process, so Bob's could predate the
    // direct message.
    const DANA: &str = "macro|dana-dm@test.com";
    sqlx::query(
        "INSERT INTO macro_user (id, username, email, stripe_customer_id)
         VALUES ('a1000000-0000-0000-0000-0000000000d4', 'dana-dm@test.com', 'dana-dm@test.com', 'stripe-dana')",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO \"User\" (id, email, \"organizationId\", macro_user_id)
         VALUES ($1, 'dana-dm@test.com', 1, 'a1000000-0000-0000-0000-0000000000d4')",
    )
    .bind(DANA)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO team_user (team_id, user_id, team_role) VALUES ($1, $2, 'member')")
        .bind(TEAM_A)
        .bind(DANA)
        .execute(&pool)
        .await
        .unwrap();
    let dm = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO comms_channels (id, channel_type, owner_id) VALUES ($1, 'direct_message', $2)",
    )
    .bind(dm)
    .bind(ALICE)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO comms_channel_participants (channel_id, user_id, role)
         VALUES ($1, $2, 'owner'), ($1, $3, 'member')",
    )
    .bind(dm)
    .bind(ALICE)
    .bind(DANA)
    .execute(&pool)
    .await
    .unwrap();
    let (service, access) = apps_service(&pool, AskedOwners::default());
    let app = app(&pool);
    let id = team_app(&app).await;
    let (private, _) = call(
        &app,
        Method::PATCH,
        &format!("/apps/{id}"),
        "alice",
        Some(json!({"sharing": "private"})),
    )
    .await;
    let alice = MacroUserIdStr::parse_from_str(ALICE).unwrap();
    let dana = MacroUserIdStr::parse_from_str(DANA).unwrap();

    let refused = access
        .generate_entity_access_receipt::<OwnerAccessLevel>(&dana, None, &id, EntityType::App)
        .await;
    let receipt = access
        .generate_entity_access_receipt::<OwnerAccessLevel>(&alice, None, &id, EntityType::App)
        .await
        .expect("alice owns the app");
    service
        .share_with_channels(
            receipt,
            vec![ChannelShare {
                channel_id: dm,
                level: Some(DataShareLevel::View),
            }],
        )
        .await
        .expect("the owner shares it");
    let listed = service.list(dana.clone()).await.expect("dana's apps");
    let opened = service
        .get(
            access
                .generate_entity_access_receipt::<ViewAccessLevel>(&dana, None, &id, EntityType::App)
                .await
                .expect("dana may open it"),
        )
        .await
        .expect("dana opens it");
    let owners_view = service
        .get(
            access
                .generate_entity_access_receipt::<ViewAccessLevel>(&alice, None, &id, EntityType::App)
                .await
                .expect("alice may open it"),
        )
        .await
        .expect("alice opens it");

    assert_eq!(private, StatusCode::OK);
    assert!(refused.is_err(), "only the owner shares an app");
    assert_eq!(owners_view.shared_channels, 1, "the owner is told the app reaches dana's DM");
    assert_eq!(opened.shared_channels, 0, "only the owner is told");
    assert!(
        listed.iter().any(|app| app.id.to_string() == id),
        "{listed:?}"
    );
    assert_eq!(
        opened.access,
        entity_access::domain::models::AccessLevel::View
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn an_app_is_never_shared_into_a_channel_off_its_team_or_without_its_owner(pool: PgPool) {
    use entity_access::domain::models::OwnerAccessLevel;
    use entity_access::domain::ports::EntityAccessService as _;
    use macro_user_id::user_id::MacroUserIdStr;
    use model_entity::EntityType;

    use crate::domain::models::{ChannelShare, DataShareLevel};

    const CAROL: &str = "macro|carol@test.com";
    // Alice with Carol, who is on team B; and Bob's own channel, which
    // Alice is not in.
    let with_carol = Uuid::now_v7();
    let without_alice = Uuid::now_v7();
    for (channel, owner, member) in [(with_carol, ALICE, CAROL), (without_alice, BOB, BOB)] {
        sqlx::query(
            "INSERT INTO comms_channels (id, channel_type, owner_id) VALUES ($1, 'private', $2)",
        )
        .bind(channel)
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO comms_channel_participants (channel_id, user_id, role)
             VALUES ($1, $2, 'owner') ON CONFLICT DO NOTHING",
        )
        .bind(channel)
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO comms_channel_participants (channel_id, user_id, role)
             VALUES ($1, $2, 'member') ON CONFLICT DO NOTHING",
        )
        .bind(channel)
        .bind(member)
        .execute(&pool)
        .await
        .unwrap();
    }
    let (service, access) = apps_service(&pool, AskedOwners::default());
    let app = app(&pool);
    let id = team_app(&app).await;
    let alice = MacroUserIdStr::parse_from_str(ALICE).unwrap();
    let receipt = || {
        let access = access.clone();
        let alice = alice.clone();
        let id = id.clone();
        async move {
            access
                .generate_entity_access_receipt::<OwnerAccessLevel>(
                    &alice,
                    None,
                    &id,
                    EntityType::App,
                )
                .await
                .expect("alice owns the app")
        }
    };

    let off_team = service
        .share_with_channels(
            receipt().await,
            vec![ChannelShare {
                channel_id: with_carol,
                level: Some(DataShareLevel::View),
            }],
        )
        .await;
    let not_hers = service
        .share_with_channels(
            receipt().await,
            vec![ChannelShare {
                channel_id: without_alice,
                level: Some(DataShareLevel::Edit),
            }],
        )
        .await;
    let channel_grants: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM entity_access WHERE source_type = 'channel'
           AND source_id IN ($1, $2)",
    )
    .bind(with_carol.to_string())
    .bind(without_alice.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();

    assert!(
        matches!(off_team, Err(AppError::Invalid(_))),
        "{off_team:?}"
    );
    assert!(
        matches!(not_hers, Err(AppError::Invalid(_))),
        "{not_hers:?}"
    );
    assert_eq!(channel_grants, 0);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_trashed_app_leaves_every_list_until_its_owner_restores_it(pool: PgPool) {
    let app = app(&pool);
    let id = team_app(&app).await;
    let path = format!("/apps/{id}");
    let trash = format!("{path}/trash");
    let listed = |list: &Value| {
        list.as_array()
            .unwrap()
            .iter()
            .any(|listed| listed["id"] == id.as_str())
    };

    let (bob_trash, _) = call(
        &app,
        Method::PUT,
        &trash,
        "bob",
        Some(json!({"trashed": true})),
    )
    .await;
    let (trashed, _) = call(
        &app,
        Method::PUT,
        &trash,
        "alice",
        Some(json!({"trashed": true})),
    )
    .await;
    let (again, _) = call(
        &app,
        Method::PUT,
        &trash,
        "alice",
        Some(json!({"trashed": true})),
    )
    .await;
    let (_, alice_list) = call(&app, Method::GET, "/apps", "alice", None).await;
    let (_, bob_list) = call(&app, Method::GET, "/apps", "bob", None).await;
    let (open, _) = call(&app, Method::GET, &path, "alice", None).await;
    let (query, _) = call(
        &app,
        Method::POST,
        &format!("{path}/queries/tasks"),
        "bob",
        None,
    )
    .await;

    assert_eq!(bob_trash, StatusCode::UNAUTHORIZED);
    assert_eq!(trashed, StatusCode::NO_CONTENT);
    assert_eq!(again, StatusCode::NOT_FOUND);
    assert!(!listed(&alice_list), "{alice_list}");
    assert!(!listed(&bob_list), "{bob_list}");
    assert_eq!(open, StatusCode::NOT_FOUND);
    assert_eq!(query, StatusCode::NOT_FOUND);

    let (restored, _) = call(
        &app,
        Method::PUT,
        &trash,
        "alice",
        Some(json!({"trashed": false})),
    )
    .await;
    let (_, bob_list) = call(&app, Method::GET, "/apps", "bob", None).await;
    let (opened, detail) = call(&app, Method::GET, &path, "bob", None).await;

    assert_eq!(restored, StatusCode::NO_CONTENT);
    assert!(listed(&bob_list), "{bob_list}");
    assert_eq!(opened, StatusCode::OK, "{detail}");
    assert_eq!(detail["sharing"], "team");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn the_intake_example_runs_its_query_as_the_viewer(pool: PgPool) {
    let app = app(&pool);

    let (status, created) = call(
        &app,
        Method::POST,
        "/apps/examples/intake-board",
        "alice",
        None,
    )
    .await;
    let id = created["id"].as_str().unwrap();
    let (query, result) = call(
        &app,
        Method::POST,
        &format!("/apps/{id}/queries/recentIntakes"),
        "alice",
        None,
    )
    .await;

    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["name"], "Client intake");
    assert!(
        created["source"]["js"]
            .as_str()
            .unwrap()
            .contains("workspace.runQuery('recentIntakes')")
    );
    assert_eq!(query, StatusCode::OK);
    // Created in the last 30 days and visible to Alice; her old task is out.
    assert_eq!(titles(&result), vec!["alice task", "team A task"]);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn an_invalid_query_is_refused_and_nothing_is_saved(pool: PgPool) {
    let app = app(&pool);
    let id = team_app(&app).await;
    let path = format!("/apps/{id}");

    let (status, body) = call(
        &app,
        Method::PATCH,
        &path,
        "alice",
        Some(json!({"queries": [{
            "name": "tooMany",
            "query": {"source": {"kind": "tasks"}, "query": {"kind": "list", "limit": 200}},
        }]})),
    )
    .await;
    let (_, stored) = call(&app, Method::GET, &path, "alice", None).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "invalid");
    assert_eq!(stored["version"], 1);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn query_runs_are_limited_per_viewer_per_app(pool: PgPool) {
    let app = app(&pool);
    let id = team_app(&app).await;
    let path = format!("/apps/{id}/queries/tasks");
    assert_eq!(allow(&app, &id, "bob", 1).await.0, StatusCode::OK);

    let mut alice = Vec::new();
    for _ in 0..6 {
        alice.push(call(&app, Method::POST, &path, "alice", None).await);
    }
    let (bob, _) = call(&app, Method::POST, &path, "bob", None).await;

    let statuses: Vec<StatusCode> = alice.iter().map(|(status, _)| *status).collect();
    assert_eq!(statuses[..5], [StatusCode::OK; 5]);
    assert_eq!(statuses[5], StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(alice[5].1["code"], "rate_limited");
    // Another viewer of the same app has a budget of their own.
    assert_eq!(bob, StatusCode::OK);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn another_authors_app_runs_only_after_its_viewer_allows_its_manifest(pool: PgPool) {
    let app = app(&pool);
    let id = team_app(&app).await;
    let path = format!("/apps/{id}");
    let query = format!("{path}/queries/tasks");

    let (_, alice_open) = call(&app, Method::GET, &path, "alice", None).await;
    let (_, bob_open) = call(&app, Method::GET, &path, "bob", None).await;
    let (before, before_body) = call(&app, Method::POST, &query, "bob", None).await;
    let (stale, _) = allow(&app, &id, "bob", 7).await;
    let (allowed, allowed_body) = allow(&app, &id, "bob", 1).await;
    let (after, _) = call(&app, Method::POST, &query, "bob", None).await;
    // Alice widens what the app reads: Bob's consent no longer covers it.
    let (edit, _) = call(
        &app,
        Method::PATCH,
        &path,
        "alice",
        Some(json!({"manifest": {"tasks": true, "contacts": true}})),
    )
    .await;
    let (_, bob_reopen) = call(&app, Method::GET, &path, "bob", None).await;
    let (widened, _) = call(&app, Method::POST, &query, "bob", None).await;
    // A code-only change that keeps the manifest keeps the consent.
    allow(&app, &id, "bob", 2).await;
    call(
        &app,
        Method::PATCH,
        &path,
        "alice",
        Some(json!({"source": {"html": "<p>three</p>"}})),
    )
    .await;
    let (_, bob_third) = call(&app, Method::GET, &path, "bob", None).await;

    // The author's own runs need no consent.
    assert_eq!(alice_open["consented"], true);
    assert_eq!(alice_open["authorId"], "macro|alice@test.com");
    assert_eq!(alice_open["manifest"]["tasks"], true);
    assert_eq!(bob_open["consented"], false);
    assert_eq!(before, StatusCode::FORBIDDEN);
    assert_eq!(before_body["code"], "undeclared");
    assert_eq!(stale, StatusCode::CONFLICT);
    assert_eq!(allowed, StatusCode::OK);
    assert_eq!(allowed_body["consented"], true);
    assert_eq!(after, StatusCode::OK);
    assert_eq!(edit, StatusCode::OK);
    assert_eq!(bob_reopen["consented"], false);
    assert_eq!(widened, StatusCode::FORBIDDEN);
    assert_eq!(bob_third["version"], 3);
    assert_eq!(bob_third["consented"], true);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_manifest_names_only_databases_and_tables_its_saver_can_open(pool: PgPool) {
    let app = app(&pool);
    let create = |manifest: Value, queries: Value| {
        json!({
            "name": "Intake",
            "source": {"html": "<p>x</p>"},
            "queries": queries,
            "manifest": manifest,
        })
    };
    let rows_query = json!([{
        "name": "rows",
        "query": {"source": {"kind": "database_rows", "tableId": INTAKE_TABLE},
                  "query": {"kind": "count"}},
    }]);

    let (ok, created) = call(
        &app,
        Method::POST,
        "/apps",
        "alice",
        Some(create(
            json!({"reads": [{"databaseId": INTAKE_DB, "tableIds": [INTAKE_TABLE], "name": "Fake"}],
                   "writes": [{"databaseId": INTAKE_DB, "tableIds": [INTAKE_TABLE]}]}),
            rows_query.clone(),
        )),
    )
    .await;
    let (unknown, _) = call(
        &app,
        Method::POST,
        "/apps",
        "alice",
        Some(create(
            json!({"reads": [{"databaseId": Uuid::now_v7(), "tableIds": [INTAKE_TABLE]}]}),
            json!([]),
        )),
    )
    .await;
    let (foreign_table, _) = call(
        &app,
        Method::POST,
        "/apps",
        "alice",
        Some(create(
            json!({"reads": [{"databaseId": INTAKE_DB, "tableIds": [OTHER_TABLE]}]}),
            json!([]),
        )),
    )
    .await;
    let (undeclared_query, _) = call(
        &app,
        Method::POST,
        "/apps",
        "alice",
        Some(create(json!({}), rows_query.clone())),
    )
    .await;
    // Bob cannot open Alice's database, so he cannot declare it.
    let (not_bobs, _) = call(
        &app,
        Method::POST,
        "/apps",
        "bob",
        Some(create(
            json!({"reads": [{"databaseId": INTAKE_DB, "tableIds": [INTAKE_TABLE]}]}),
            json!([]),
        )),
    )
    .await;

    assert_eq!(ok, StatusCode::CREATED, "{created}");
    // The server names the database, whatever the request said.
    assert_eq!(created["manifest"]["reads"][0]["name"], "Client intake");
    assert_eq!(created["manifest"]["writes"][0]["name"], "Client intake");
    assert_eq!(unknown, StatusCode::BAD_REQUEST);
    assert_eq!(foreign_table, StatusCode::BAD_REQUEST);
    assert_eq!(undeclared_query, StatusCode::BAD_REQUEST);
    assert_eq!(not_bobs, StatusCode::BAD_REQUEST);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn row_reads_and_writes_hold_to_the_manifest_consent_and_limit(pool: PgPool) {
    let app = app(&pool);
    let (status, created) = call(
        &app,
        Method::POST,
        "/apps",
        "alice",
        Some(json!({
            "name": "Intake",
            "sharing": "team",
            "source": {"html": "<p>x</p>"},
            "manifest": {
                "reads": [{"databaseId": INTAKE_DB, "tableIds": [INTAKE_TABLE]}],
                "writes": [{"databaseId": INTAKE_DB, "tableIds": [INTAKE_TABLE]}],
            },
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();
    let read = |database: Uuid| json!({"databaseId": database, "sql": "SELECT * FROM \"T\""});
    let cell = json!([{"column": Uuid::now_v7(), "value": {"type": "text", "value": "Ada"}}]);
    let add = |table: Uuid| json!({"databaseId": INTAKE_DB, "tableId": table, "cells": cell});
    let rows = |path: &str| format!("/apps/{id}/rows/{path}");

    let (read_ok, answer) = call(
        &app,
        Method::POST,
        &rows("read"),
        "alice",
        Some(read(INTAKE_DB)),
    )
    .await;
    let (read_other, read_other_body) = call(
        &app,
        Method::POST,
        &rows("read"),
        "alice",
        Some(read(Uuid::now_v7())),
    )
    .await;
    let (add_ok, added) = call(
        &app,
        Method::POST,
        &rows("add"),
        "alice",
        Some(add(INTAKE_TABLE)),
    )
    .await;
    let (add_other, _) = call(
        &app,
        Method::POST,
        &rows("add"),
        "alice",
        Some(add(OTHER_TABLE)),
    )
    .await;
    let (update_ok, _) = call(
        &app,
        Method::POST,
        &rows("update"),
        "alice",
        Some(json!({"databaseId": INTAKE_DB, "tableId": INTAKE_TABLE,
                    "rowId": Uuid::now_v7(), "cells": cell})),
    )
    .await;
    // Alice's five calls are spent: the sixth is refused, as query runs are.
    let (limited, limited_body) = call(
        &app,
        Method::POST,
        &rows("read"),
        "alice",
        Some(read(INTAKE_DB)),
    )
    .await;
    // Bob runs Alice's app only once he allows it, and then as himself.
    let (bob_before, bob_before_body) = call(
        &app,
        Method::POST,
        &rows("read"),
        "bob",
        Some(read(INTAKE_DB)),
    )
    .await;
    allow(&app, &id, "bob", 1).await;
    let (bob_after, bob_answer) = call(
        &app,
        Method::POST,
        &rows("read"),
        "bob",
        Some(read(INTAKE_DB)),
    )
    .await;

    assert_eq!(read_ok, StatusCode::OK, "{answer}");
    // The read sees only the declared table, as the viewer.
    assert_eq!(answer["columns"], json!([INTAKE_TABLE.to_string()]));
    assert_eq!(answer["rowIds"], json!(["macro|alice@test.com"]));
    assert_eq!(read_other, StatusCode::FORBIDDEN);
    assert_eq!(read_other_body["code"], "undeclared");
    assert_eq!(add_ok, StatusCode::OK);
    assert_eq!(added["rowId"], INTAKE_TABLE.to_string());
    assert_eq!(add_other, StatusCode::FORBIDDEN);
    assert_eq!(update_ok, StatusCode::OK);
    assert_eq!(limited, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(limited_body["code"], "rate_limited");
    assert_eq!(bob_before, StatusCode::FORBIDDEN);
    assert_eq!(bob_before_body["code"], "undeclared");
    assert_eq!(bob_after, StatusCode::OK);
    assert_eq!(bob_answer["rowIds"], json!(["macro|bob@test.com"]));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_row_write_takes_cells_by_column_and_says_why_a_bad_one_was_refused(pool: PgPool) {
    let app = app(&pool);
    let (status, created) = call(
        &app,
        Method::POST,
        "/apps",
        "alice",
        Some(json!({
            "name": "Intake",
            "sharing": "team",
            "source": {"html": "<p>x</p>"},
            "manifest": {
                "reads": [{"databaseId": INTAKE_DB, "tableIds": [INTAKE_TABLE]}],
                "writes": [{"databaseId": INTAKE_DB, "tableIds": [INTAKE_TABLE]}],
            },
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let path = format!("/apps/{}/rows/add", created["id"].as_str().unwrap());
    let column = Uuid::now_v7().to_string();
    let add =
        |cells: Value| json!({"databaseId": INTAKE_DB, "tableId": INTAKE_TABLE, "cells": cells});
    let mut keyed = serde_json::Map::new();
    // A date alone is a whole day, as the reference shows it.
    keyed.insert(
        column.clone(),
        json!({"type": "date", "value": "2026-11-06"}),
    );

    let (by_column, added) = call(
        &app,
        Method::POST,
        &path,
        "alice",
        Some(add(Value::Object(keyed))),
    )
    .await;
    let (as_list, _) = call(
        &app,
        Method::POST,
        &path,
        "alice",
        Some(add(
            json!([{"column": column, "value": {"type": "text", "value": "Ada"}}]),
        )),
    )
    .await;
    let (wrong_date, why) = call(
        &app,
        Method::POST,
        &path,
        "alice",
        Some(add(
            json!([{"column": column, "value": {"type": "date", "value": "next Friday"}}]),
        )),
    )
    .await;
    let (wrong_shape, shape_why) =
        call(&app, Method::POST, &path, "alice", Some(add(json!("Ada")))).await;

    assert_eq!(by_column, StatusCode::OK, "{added}");
    assert_eq!(added["rowId"], json!(INTAKE_TABLE));
    assert_eq!(as_list, StatusCode::OK);
    // The reason reaches the app as a refusal it may show, not a bare 422.
    assert_eq!(wrong_date, StatusCode::BAD_REQUEST);
    assert_eq!(why["code"], "invalid");
    let message = why["message"].as_str().unwrap();
    assert_eq!(
        message,
        "The row was not saved: cells[0].value.value: a date is YYYY-MM-DD or a full timestamp such as 2026-11-06T09:30:00Z"
    );
    assert_eq!(wrong_shape, StatusCode::BAD_REQUEST);
    assert!(
        shape_why["message"]
            .as_str()
            .unwrap()
            .contains("cells as an object keyed by column id"),
        "{shape_why}"
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn team_edit_lets_teammates_edit_but_only_the_owner_reshares(pool: PgPool) {
    let app = app(&pool);
    let id = team_app(&app).await;
    let path = format!("/apps/{id}");
    let edit = |who: &'static str, body: Value| call(&app, Method::PATCH, &path, who, Some(body));

    // "Team can use": a teammate opens it but cannot change it.
    let (use_only, _) = edit("bob", json!({"source": {"html": "<p>bob</p>"}})).await;
    let (bob_share, _) = edit("bob", json!({"sharing": "team_edit"})).await;
    let (share, shared) = edit("alice", json!({"sharing": "team_edit"})).await;
    let (_, bob_open) = call(&app, Method::GET, &path, "bob", None).await;
    // "Team can edit": each teammate edit is a version saved by them.
    let (bob_edit, bob_edited) = edit(
        "bob",
        json!({"source": {"html": "<p>bob</p>"}, "note": "Bob's change", "baseVersion": 1}),
    )
    .await;
    let (stale, stale_body) = edit(
        "bob",
        json!({"source": {"html": "<p>late</p>"}, "baseVersion": 1}),
    )
    .await;
    // The manifest is checked against what Bob can open, not Alice.
    let (not_bobs, _) = edit(
        "bob",
        json!({"manifest": {"tasks": true,
                            "reads": [{"databaseId": INTAKE_DB, "tableIds": [INTAKE_TABLE]}]}}),
    )
    .await;
    let (reshare, reshare_body) = edit("bob", json!({"sharing": "private"})).await;
    let (bob_restore, bob_restored) = call(
        &app,
        Method::POST,
        &format!("{path}/restore"),
        "bob",
        Some(json!({"version": 1})),
    )
    .await;
    let (_, versions) = call(
        &app,
        Method::GET,
        &format!("{path}/versions"),
        "alice",
        None,
    )
    .await;
    let (bob_delete, _) = call(&app, Method::DELETE, &path, "bob", None).await;
    // Someone off the team never edits, whatever the sharing.
    let (carol_edit, _) = edit("carol", json!({"source": {"html": "<p>carol</p>"}})).await;
    let (carol_restore, _) = call(
        &app,
        Method::POST,
        &format!("{path}/restore"),
        "carol",
        Some(json!({"version": 1})),
    )
    .await;
    // Back to "Team can use": the teammate's edit right goes with it.
    let (unshare, unshared) = edit("alice", json!({"sharing": "team"})).await;
    let (after, _) = edit("bob", json!({"source": {"html": "<p>again</p>"}})).await;
    let (_, bob_reopen) = call(&app, Method::GET, &path, "bob", None).await;

    assert_eq!(use_only, StatusCode::UNAUTHORIZED);
    assert_eq!(bob_share, StatusCode::UNAUTHORIZED);
    assert_eq!(share, StatusCode::OK);
    assert_eq!(shared["sharing"], "team_edit");
    assert_eq!(bob_open["access"], "edit");
    assert_eq!(bob_open["sharing"], "team_edit");
    assert_eq!(bob_edit, StatusCode::OK, "{bob_edited}");
    assert_eq!(bob_edited["version"], 2);
    assert_eq!(bob_edited["authorId"], "macro|bob@test.com");
    assert_eq!(bob_edited["queries"][0]["name"], "tasks");
    assert_eq!(stale, StatusCode::CONFLICT);
    assert_eq!(stale_body["code"], "stale");
    assert_eq!(not_bobs, StatusCode::BAD_REQUEST);
    assert_eq!(reshare, StatusCode::FORBIDDEN);
    assert_eq!(reshare_body["code"], "forbidden");
    assert_eq!(bob_restore, StatusCode::OK, "{bob_restored}");
    assert_eq!(bob_restored["version"], 3);
    assert_eq!(bob_restored["source"]["html"], "<p>one</p>");
    assert_eq!(bob_restored["sharing"], "team_edit");
    let saved_by: Vec<(&str, &str)> = versions
        .as_array()
        .unwrap()
        .iter()
        .map(|version| {
            (
                version["note"].as_str().unwrap(),
                version["createdBy"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        saved_by,
        vec![
            ("Restored version 1", "macro|bob@test.com"),
            ("Bob's change", "macro|bob@test.com"),
            ("Created", "macro|alice@test.com"),
        ]
    );
    assert_eq!(bob_delete, StatusCode::UNAUTHORIZED);
    assert_eq!(carol_edit, StatusCode::UNAUTHORIZED);
    assert_eq!(carol_restore, StatusCode::UNAUTHORIZED);
    assert_eq!(unshare, StatusCode::OK);
    assert_eq!(unshared["sharing"], "team");
    assert_eq!(after, StatusCode::UNAUTHORIZED);
    assert_eq!(bob_reopen["access"], "view");
    assert_eq!(bob_reopen["version"], 3);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_teammates_edit_asks_others_again_only_for_a_new_manifest(pool: PgPool) {
    let app = app(&pool);
    let (status, created) = call(
        &app,
        Method::POST,
        "/apps",
        "alice",
        Some(json!({
            "name": "Task board",
            "sharing": "team_edit",
            "source": {"html": "<p>one</p>"},
            "queries": [{
                "name": "tasks",
                "query": {"source": {"kind": "tasks"}, "query": {"kind": "list", "limit": 20}},
            }],
            "manifest": {"tasks": true},
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["sharing"], "team_edit");
    let id = created["id"].as_str().unwrap().to_owned();
    let path = format!("/apps/{id}");
    let query = format!("{path}/queries/tasks");
    let edit = |who: &'static str, body: Value| call(&app, Method::PATCH, &path, who, Some(body));
    let open = |who: &'static str| call(&app, Method::GET, &path, who, None);

    // Bob changes only the code: Alice wrote the manifest it keeps, so her
    // runs go on without asking.
    let (code_only, _) = edit("bob", json!({"source": {"html": "<p>two</p>"}})).await;
    let (_, alice_code_only) = open("alice").await;
    let (alice_runs, _) = call(&app, Method::POST, &query, "alice", None).await;
    // Bob widens what it reads. He saved it, so it runs for him; Alice must
    // allow the new manifest before it runs for her.
    let (widen, _) = edit(
        "bob",
        json!({"manifest": {"tasks": true, "contacts": true}}),
    )
    .await;
    let (_, bob_widened) = open("bob").await;
    let (_, alice_widened) = open("alice").await;
    let (alice_blocked, alice_blocked_body) = call(&app, Method::POST, &query, "alice", None).await;
    let (alice_allows, _) = allow(&app, &id, "alice", 3).await;
    // Alice changes only the code: Bob's own manifest still covers him.
    let (alice_code, _) = edit("alice", json!({"source": {"html": "<p>four</p>"}})).await;
    let (_, bob_after) = open("bob").await;
    let (bob_runs, _) = call(&app, Method::POST, &query, "bob", None).await;
    // Carol, off the team, neither opens nor runs it.
    let (carol_open, _) = open("carol").await;

    assert_eq!(code_only, StatusCode::OK);
    assert_eq!(alice_code_only["authorId"], "macro|bob@test.com");
    assert_eq!(alice_code_only["consented"], true);
    assert_eq!(alice_runs, StatusCode::OK);
    assert_eq!(widen, StatusCode::OK);
    assert_eq!(bob_widened["consented"], true);
    assert_eq!(alice_widened["consented"], false);
    assert_eq!(alice_blocked, StatusCode::FORBIDDEN);
    assert_eq!(alice_blocked_body["code"], "undeclared");
    assert_eq!(alice_allows, StatusCode::OK);
    assert_eq!(alice_code, StatusCode::OK);
    assert_eq!(bob_after["version"], 4);
    assert_eq!(bob_after["consented"], true);
    assert_eq!(bob_runs, StatusCode::OK);
    assert_eq!(carol_open, StatusCode::UNAUTHORIZED);
}

#[test]
fn every_row_write_reads_its_cells_in_either_form() {
    use crate::domain::models::{AddAppRow, UpdateAppRow, UpsertAppRow};
    let column = Uuid::now_v7();
    let mut keyed = serde_json::Map::new();
    keyed.insert(column.to_string(), json!({"type": "number", "value": 3}));
    for cells in [
        Value::Object(keyed),
        json!([{"column": column, "value": {"type": "number", "value": 3}}]),
    ] {
        let body = json!({
            "databaseId": INTAKE_DB, "tableId": INTAKE_TABLE, "rowId": Uuid::now_v7(),
            "keyColumnId": column, "cells": cells,
        });
        let add: AddAppRow = serde_json::from_value(body.clone()).unwrap();
        let update: UpdateAppRow = serde_json::from_value(body.clone()).unwrap();
        let upsert: UpsertAppRow = serde_json::from_value(body).unwrap();
        for written in [add.cells, update.cells, upsert.cells] {
            assert_eq!(written.len(), 1);
            assert_eq!(*written[0].column.as_uuid(), column);
            assert_eq!(written[0].value, models_databases::CellValue::Number(3.0));
        }
    }
}

/// An app saved before labeled cells keeps reading the raw shape its code
/// was written for; a version whose manifest asks for labeled cells reads
/// those. The shape is not a data right, so a teammate who allowed the app
/// is not asked again when only the shape changes.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn an_old_app_reads_raw_cells_and_a_labeled_one_reads_labels(pool: PgPool) {
    let app = app(&pool);
    let reads = json!([{"databaseId": INTAKE_DB, "tableIds": [INTAKE_TABLE]}]);
    let (status, created) = call(
        &app,
        Method::POST,
        "/apps",
        "alice",
        Some(json!({
            "name": "Old intake",
            "sharing": "team",
            "source": {"html": "<p>x</p>"},
            "manifest": {"reads": reads},
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();
    let read = json!({"databaseId": INTAKE_DB, "sql": "SELECT * FROM \"T\""});
    let rows = format!("/apps/{id}/rows/read");

    let (old_status, old) = call(&app, Method::POST, &rows, "alice", Some(read.clone())).await;
    allow(&app, &id, "bob", 1).await;
    let (status, edited) = call(
        &app,
        Method::PATCH,
        &format!("/apps/{id}"),
        "alice",
        Some(json!({"manifest": {"reads": reads, "cells": "labeled"}, "baseVersion": 1})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    let (new_status, new) = call(&app, Method::POST, &rows, "alice", Some(read.clone())).await;
    let (bob_status, bob) = call(&app, Method::POST, &rows, "bob", Some(read)).await;

    assert_eq!(old_status, StatusCode::OK, "{old}");
    assert_eq!(old["rows"], json!([{"shape": "raw"}]));
    assert!(created["manifest"].get("cells").is_none(), "{created}");
    assert_eq!(edited["manifest"]["cells"], "labeled");
    assert_eq!(new_status, StatusCode::OK, "{new}");
    assert_eq!(new["rows"], json!([{"shape": "labeled"}]));
    // Never sent: the raw copy stays on the server.
    assert!(new.get("rawRows").is_none() && new.get("raw_rows").is_none());
    assert_eq!(bob_status, StatusCode::OK, "{bob}");
    assert_eq!(bob["rows"], json!([{"shape": "labeled"}]));
}

fn declared(database: Uuid, table: Uuid) -> Value {
    json!({"databaseId": database, "tableIds": [table]})
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn sharing_an_app_shares_the_data_it_declares(pool: PgPool) {
    seed_databases(&pool).await;
    let asked = AskedOwners::default();
    let app = app_asking(&pool, asked.clone());
    // Shared on create: the leads database is Bob's, so Alice cannot share
    // it; Bob is asked, and the app waits for him.
    let (status, created) = call(
        &app,
        Method::POST,
        "/apps",
        "alice",
        Some(json!({
            "name": "Pipeline",
            "sharing": "team",
            "source": {"html": "<p>x</p>"},
            "manifest": {"reads": [declared(LEADS_DB, LEADS_TABLE)]},
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["sharedData"][0]["name"], "Leads");
    assert_eq!(created["sharedData"][0]["outcome"]["kind"], "pending_owner");
    // Bob set no name, so the app never shows his email: "its owner".
    assert_eq!(
        created["sharedData"][0]["outcome"],
        json!({"kind": "pending_owner", "ownerName": "its owner"})
    );
    assert_eq!(
        asked.asked(),
        vec![(BOB.to_owned(), LEADS_DB, crate::domain::models::DataShareLevel::View)]
    );
    assert_eq!(team_grant(&pool, LEADS_DB).await, None);
    let path = format!("/apps/{}", created["id"].as_str().unwrap());
    let patch = |body: Value| call(&app, Method::PATCH, &path, "alice", Some(body));

    // A version that writes a new database, saved while shared, shares it
    // at edit; the team had no grant before. Bob is not asked again about
    // the database the version before already needed.
    assert_eq!(team_grant(&pool, INTAKE_DB).await, None);
    let (status, widened) = patch(json!({"manifest": {
        "reads": [declared(LEADS_DB, LEADS_TABLE)],
        "writes": [declared(INTAKE_DB, INTAKE_TABLE)],
    }}))
    .await;
    assert_eq!(status, StatusCode::OK, "{widened}");
    assert_eq!(widened["sharedData"][0]["outcome"]["kind"], "pending_owner");
    assert_eq!(widened["sharedData"][1]["name"], "Client intake");
    assert_eq!(widened["sharedData"][1]["level"], "edit");
    assert_eq!(widened["sharedData"][1]["outcome"], json!({"kind": "shared"}));
    assert_eq!(team_grant(&pool, INTAKE_DB).await.as_deref(), Some("edit"));
    assert_eq!(asked.asked().len(), 1);

    // A version that only reads it needs view, which edit covers: the
    // grant is never lowered.
    let (_, narrowed) = patch(json!({"manifest": {"reads": [declared(INTAKE_DB, INTAKE_TABLE)]}})).await;
    assert_eq!(
        narrowed["sharedData"],
        json!([{"databaseId": INTAKE_DB, "name": "Client intake", "level": "view",
                "outcome": {"kind": "already_shared"}}])
    );
    assert_eq!(team_grant(&pool, INTAKE_DB).await.as_deref(), Some("edit"));

    // Making the app private keeps the data shared.
    let (_, private) = patch(json!({"sharing": "private"})).await;
    assert_eq!(private["sharing"], "private");
    assert!(private.get("sharedData").is_none(), "{private}");
    assert_eq!(team_grant(&pool, INTAKE_DB).await.as_deref(), Some("edit"));

    // A code-only edit of a private app shares nothing.
    let (_, edited) = patch(json!({"source": {"html": "<p>y</p>"}})).await;
    assert!(edited.get("sharedData").is_none(), "{edited}");
    // Sharing it again reports each database again.
    let (_, again) = patch(json!({"sharing": "team_edit"})).await;
    assert_eq!(again["sharedData"][0]["outcome"], json!({"kind": "already_shared"}));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_team_editor_shares_what_they_own_and_asks_the_owner_for_the_rest(pool: PgPool) {
    seed_databases(&pool).await;
    let asked = AskedOwners::default();
    let app = app_asking(&pool, asked.clone());
    let (status, created) = call(
        &app,
        Method::POST,
        "/apps",
        "alice",
        Some(json!({
            "name": "Deal desk",
            "sharing": "team_edit",
            "source": {"html": "<p>x</p>"},
            "manifest": {"tasks": true},
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let path = format!("/apps/{}", created["id"].as_str().unwrap());

    // Bob reads his own leads and writes Alice's deals, which the team can
    // only view but Alice let him edit.
    grant(&pool, DEALS_DB, BOB, "edit").await;
    let (status, saved) = call(
        &app,
        Method::PATCH,
        &path,
        "bob",
        Some(json!({"manifest": {
            "tasks": true,
            "reads": [declared(LEADS_DB, LEADS_TABLE)],
            "writes": [declared(DEALS_DB, DEALS_TABLE)],
        }})),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{saved}");
    // His own database is shared with his rights.
    assert_eq!(saved["sharedData"][0]["name"], "Leads");
    assert_eq!(saved["sharedData"][0]["outcome"], json!({"kind": "shared"}));
    assert_eq!(team_grant(&pool, LEADS_DB).await.as_deref(), Some("view"));
    // Alice's is not shared by him: she is asked, and it waits for her.
    assert_eq!(saved["sharedData"][1]["name"], "Team A deals");
    assert_eq!(saved["sharedData"][1]["level"], "edit");
    assert_eq!(saved["sharedData"][1]["outcome"]["kind"], "pending_owner");
    assert_eq!(saved["sharedData"][1]["outcome"]["ownerName"], "its owner");
    assert_eq!(team_grant(&pool, DEALS_DB).await.as_deref(), Some("view"));
    assert_eq!(
        asked.asked(),
        vec![(ALICE.to_owned(), DEALS_DB, crate::domain::models::DataShareLevel::Edit)]
    );

    // Anyone opening the app sees what it still waits on.
    let (_, opened) = call(&app, Method::GET, &path, "bob", None).await;
    assert_eq!(
        opened["sharedData"],
        json!([saved["sharedData"][1].clone()])
    );
    // A later code-only save does not ask Alice again.
    let (_, again) = call(
        &app,
        Method::PATCH,
        &path,
        "bob",
        Some(json!({"source": {"html": "<p>y</p>"}})),
    )
    .await;
    assert_eq!(again["sharedData"][1]["outcome"]["kind"], "pending_owner");
    assert_eq!(asked.asked().len(), 1);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_restore_names_the_database_the_restorer_cannot_open(pool: PgPool) {
    let app = app(&pool);
    let (status, created) = call(
        &app,
        Method::POST,
        "/apps",
        "alice",
        Some(json!({
            "name": "Loans",
            "sharing": "team_edit",
            "source": {"html": "<p>x</p>"},
            "manifest": {"reads": [declared(INTAKE_DB, INTAKE_TABLE)]},
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let path = format!("/apps/{}", created["id"].as_str().unwrap());
    let (edit, _) = call(
        &app,
        Method::PATCH,
        &path,
        "alice",
        Some(json!({"manifest": {"tasks": true}})),
    )
    .await;
    assert_eq!(edit, StatusCode::OK);

    // Bob can edit the app but cannot open the database version 1 reads.
    let (restore, refused) = call(
        &app,
        Method::POST,
        &format!("{path}/restore"),
        "bob",
        Some(json!({"version": 1})),
    )
    .await;

    assert_eq!(restore, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["code"], "data_unavailable");
    assert_eq!(refused["database"], "Client intake");
    assert_eq!(
        refused["message"],
        "You can't open Client intake, which this version uses. Ask the owner to share it."
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_saver_who_can_only_view_a_database_cannot_declare_writing_it(pool: PgPool) {
    seed_databases(&pool).await;
    let app = app(&pool);
    // Alice can open Bob's leads but not edit them.
    let (status, refused) = call(
        &app,
        Method::POST,
        "/apps",
        "alice",
        Some(json!({
            "name": "Leads board",
            "sharing": "team",
            "source": {"html": "<p>x</p>"},
            "manifest": {"writes": [declared(LEADS_DB, LEADS_TABLE)]},
        })),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["message"],
        "You can only view Leads, so an app you save cannot change it."
    );
    assert_eq!(team_grant(&pool, LEADS_DB).await, None);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn an_owner_off_the_team_is_never_asked_or_named(pool: PgPool) {
    let asked = AskedOwners::default();
    let app = app_asking(&pool, asked.clone());
    let (status, created) = call(
        &app,
        Method::POST,
        "/apps",
        "alice",
        Some(json!({
            "name": "Cross-team",
            "sharing": "team",
            "source": {"html": "<p>x</p>"},
            "manifest": {"reads": [declared(CAROLS_DB, CAROLS_TABLE)]},
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let not_owner = json!({"kind": "skipped", "reason": "not_owner"});
    assert_eq!(created["sharedData"][0]["outcome"], not_owner);
    assert!(asked.asked().is_empty());
    let (_, opened) = call(
        &app,
        Method::GET,
        &format!("/apps/{}", created["id"].as_str().unwrap()),
        "bob",
        None,
    )
    .await;
    assert_eq!(opened["sharedData"][0]["outcome"], not_owner);
    assert!(!opened.to_string().contains("carol"), "{opened}");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn the_owner_approves_a_share_only_while_the_app_still_needs_it(pool: PgPool) {
    seed_databases(&pool).await;
    let app = app(&pool);
    let (_, created) = call(
        &app,
        Method::POST,
        "/apps",
        "alice",
        Some(json!({
            "name": "Pipeline",
            "sharing": "team",
            "source": {"html": "<p>x</p>"},
            "manifest": {"reads": [declared(LEADS_DB, LEADS_TABLE)]},
        })),
    )
    .await;
    let path = format!("/apps/{}", created["id"].as_str().unwrap());
    let approve_path = format!("{path}/data-share/approve");
    let approve = |who: &'static str, level: &str| {
        call(
            &app,
            Method::POST,
            &approve_path,
            who,
            Some(json!({"databaseId": LEADS_DB, "level": level})),
        )
    };

    // Only the database's owner may approve, and only the level the app needs.
    assert_eq!(approve("alice", "view").await.0, StatusCode::FORBIDDEN);
    assert_eq!(approve("bob", "edit").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(team_grant(&pool, LEADS_DB).await, None);
    let (status, approved) = approve("bob", "view").await;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["outcome"], json!({"kind": "shared"}));
    assert_eq!(team_grant(&pool, LEADS_DB).await.as_deref(), Some("view"));
    // Approving again changes nothing.
    assert_eq!(
        approve("bob", "view").await.1["outcome"],
        json!({"kind": "already_shared"})
    );
    // Once the app is private, a stale approval is refused.
    let (_, _) = call(
        &app,
        Method::PATCH,
        &path,
        "alice",
        Some(json!({"sharing": "private"})),
    )
    .await;
    assert_ne!(approve("bob", "view").await.0, StatusCode::OK);
}

/// Alice's private app declaring `manifest`, then shared with team A the way
/// apps were before sharing an app shared its data: only the app's grant.
async fn shared_before_its_data(app: &axum::Router, pool: &PgPool, manifest: Value) -> String {
    let (status, created) = call(
        app,
        Method::POST,
        "/apps",
        "alice",
        Some(json!({
            "name": "Loans board",
            "source": {"html": "<p>x</p>"},
            "manifest": manifest,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();
    sqlx::query(
        "INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level)
         VALUES ($1::uuid, 'app', $2, 'team', 'view')",
    )
    .bind(&id)
    .bind(TEAM_A.to_string())
    .execute(pool)
    .await
    .unwrap();
    format!("/apps/{id}")
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn an_app_shared_before_its_data_heals_when_its_owner_opens_it(pool: PgPool) {
    seed_databases(&pool).await;
    let asked = AskedOwners::default();
    let app = app_asking(&pool, asked.clone());
    // Alice owns the app and the database it writes; the team has neither
    // grant on the database.
    let path = shared_before_its_data(
        &app,
        &pool,
        json!({"writes": [declared(INTAKE_DB, INTAKE_TABLE)]}),
    )
    .await;
    assert_eq!(team_grant(&pool, INTAKE_DB).await, None);

    // A teammate opening it only sees that it waits for Alice.
    let (status, bob_first) = call(&app, Method::GET, &path, "bob", None).await;
    assert_eq!(status, StatusCode::OK, "{bob_first}");
    assert_eq!(
        bob_first["sharedData"][0]["outcome"],
        json!({"kind": "pending_owner", "ownerName": "its owner"})
    );
    assert_eq!(team_grant(&pool, INTAKE_DB).await, None);

    // Alice opening it is never told to wait for herself: the share is
    // made then, at the level the app needs.
    let (status, opened) = call(&app, Method::GET, &path, "alice", None).await;
    assert_eq!(status, StatusCode::OK, "{opened}");
    assert!(opened.get("sharedData").is_none(), "{opened}");
    assert_eq!(team_grant(&pool, INTAKE_DB).await.as_deref(), Some("edit"));
    assert!(asked.asked().is_empty());

    // Now the teammate's open waits on nothing, and opening again changes
    // nothing.
    let (_, bob_after) = call(&app, Method::GET, &path, "bob", None).await;
    assert!(bob_after.get("sharedData").is_none(), "{bob_after}");
    let (_, again) = call(&app, Method::GET, &path, "alice", None).await;
    assert!(again.get("sharedData").is_none(), "{again}");
    assert_eq!(team_grant(&pool, INTAKE_DB).await.as_deref(), Some("edit"));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn an_app_shared_before_its_data_asks_the_data_owner_who_approves_instead_of_opening(
    pool: PgPool,
) {
    seed_databases(&pool).await;
    let asked = AskedOwners::default();
    let app = app_asking(&pool, asked.clone());
    // Alice's app reads Bob's leads, which she cannot share.
    let path = shared_before_its_data(
        &app,
        &pool,
        json!({"reads": [declared(LEADS_DB, LEADS_TABLE)]}),
    )
    .await;

    // The app's owner opening it asks Bob, once however often she opens it.
    for _ in 0..2 {
        let (status, opened) = call(&app, Method::GET, &path, "alice", None).await;
        assert_eq!(status, StatusCode::OK, "{opened}");
        assert_eq!(opened["sharedData"][0]["outcome"]["kind"], "pending_owner");
    }
    assert_eq!(
        asked.asked(),
        vec![(BOB.to_owned(), LEADS_DB, crate::domain::models::DataShareLevel::View)]
    );

    // Bob opening Alice's app is not consent: nothing is shared, he is not
    // told to wait for himself, and the request stays the one he was sent.
    let (status, bob) = call(&app, Method::GET, &path, "bob", None).await;
    assert_eq!(status, StatusCode::OK, "{bob}");
    assert!(bob.get("sharedData").is_none(), "{bob}");
    assert_eq!(team_grant(&pool, LEADS_DB).await, None);
    assert_eq!(asked.asked().len(), 1);

    // His Approve shares it, and then nothing waits.
    let (status, approved) = call(
        &app,
        Method::POST,
        &format!("{path}/data-share/approve"),
        "bob",
        Some(json!({"databaseId": LEADS_DB, "level": "view"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["outcome"], json!({"kind": "shared"}));
    assert_eq!(team_grant(&pool, LEADS_DB).await.as_deref(), Some("view"));
    let (_, alice) = call(&app, Method::GET, &path, "alice", None).await;
    assert!(alice.get("sharedData").is_none(), "{alice}");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn an_apps_actions_run_as_its_viewer_held_to_its_manifest_and_consent(pool: PgPool) {
    let app = app(&pool);
    let action = |table: Uuid| {
        json!({"name": "addClient", "label": "Add client", "kind": "addRow",
               "databaseId": INTAKE_DB, "tableId": table,
               "inputs": [{"name": "client", "columnId": NAME_COLUMN, "required": true}]})
    };
    let manifest = |table: Uuid| {
        json!({
            "writes": [{"databaseId": INTAKE_DB, "tableIds": [INTAKE_TABLE]}],
            "actions": [action(table)],
        })
    };
    let create = |manifest: Value| {
        json!({"name": "Intake", "sharing": "team", "source": {"html": "<p>x</p>"},
               "manifest": manifest})
    };
    let (undeclared_table, refused) =
        call(&app, Method::POST, "/apps", "alice", Some(create(manifest(OTHER_TABLE)))).await;
    let (status, created) =
        call(&app, Method::POST, "/apps", "alice", Some(create(manifest(INTAKE_TABLE)))).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();
    let run = |name: &str| format!("/apps/{id}/actions/{name}");

    let (listed_status, listed) =
        call(&app, Method::GET, &format!("/apps/{id}/actions"), "alice", None).await;
    let (ran, ran_body) = call(
        &app,
        Method::POST,
        &run("addClient"),
        "alice",
        Some(json!({"input": {"client": "Ada"}})),
    )
    .await;
    let (missing, missing_body) = call(
        &app,
        Method::POST,
        &run("addClient"),
        "alice",
        Some(json!({"input": {}})),
    )
    .await;
    let (builtin, builtin_body) = call(
        &app,
        Method::POST,
        &run("addRow"),
        "alice",
        Some(json!({"input": {"tableId": INTAKE_TABLE, "cells": {"Name": "Grace"}}})),
    )
    .await;
    let (unknown, _) = call(&app, Method::POST, &run("deleteEverything"), "alice", Some(json!({}))).await;
    // Bob runs Alice's action only once he allows the app, and then as himself.
    let input = json!({"input": {"client": "Lin"}});
    let (bob_before, bob_before_body) =
        call(&app, Method::POST, &run("addClient"), "bob", Some(input.clone())).await;
    allow(&app, &id, "bob", 1).await;
    let (bob_after, _) = call(&app, Method::POST, &run("addClient"), "bob", Some(input)).await;

    assert_eq!(undeclared_table, StatusCode::BAD_REQUEST, "{refused}");
    assert!(refused["message"].as_str().unwrap().contains("do not declare"), "{refused}");
    // Adding an action is not a new right: the creator runs it at once.
    assert_eq!(created["consented"], true);
    assert_eq!(listed_status, StatusCode::OK, "{listed}");
    let names: Vec<&str> = listed["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|action| action["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["addClient", "addRow", "updateRow"]);
    assert_eq!(listed["actions"][0]["inputs"][0]["column"], "Name");
    assert_eq!(ran, StatusCode::OK, "{ran_body}");
    assert_eq!(ran_body["rowId"], INTAKE_TABLE.to_string());
    assert_eq!(missing, StatusCode::BAD_REQUEST);
    assert!(missing_body["message"].as_str().unwrap().contains("needs input"));
    assert_eq!(builtin, StatusCode::OK, "{builtin_body}");
    assert_eq!(unknown, StatusCode::NOT_FOUND);
    assert_eq!(bob_before, StatusCode::FORBIDDEN);
    assert_eq!(bob_before_body["code"], "undeclared");
    assert_eq!(bob_after, StatusCode::OK);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_task_button_makes_the_task_as_its_viewer(pool: PgPool) {
    let app = app(&pool);
    let manifest = |create_tasks: bool| {
        json!({
            "reads": [{"databaseId": INTAKE_DB, "tableIds": [INTAKE_TABLE]}],
            "createTasks": create_tasks,
            "actions": [{"name": "followUp", "label": "Create follow-up task", "kind": "createTask",
                         "databaseId": INTAKE_DB, "tableId": INTAKE_TABLE,
                         "inputs": [{"name": "title", "field": "title", "required": true},
                                    {"name": "row", "field": "rowId"}]}],
        })
    };
    let create = |manifest: Value| {
        json!({"name": "Intake", "sharing": "team", "source": {"html": "<p>x</p>"},
               "manifest": manifest})
    };
    let (undeclared, refused) =
        call(&app, Method::POST, "/apps", "alice", Some(create(manifest(false)))).await;
    let (status, created) =
        call(&app, Method::POST, "/apps", "alice", Some(create(manifest(true)))).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();
    let (ran, ran_body) = call(
        &app,
        Method::POST,
        &format!("/apps/{id}/actions/followUp"),
        "alice",
        Some(json!({"input": {"title": "Call Ada", "row": Uuid::now_v7()}})),
    )
    .await;

    assert_eq!(undeclared, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(ran, StatusCode::OK, "{ran_body}");
    // Pressed in the app: the person's own task, no agent.
    assert_eq!(ran_body["taskId"], "macro|alice@test.com:Call Ada:true:");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn the_viewer_is_who_is_signed_in_never_who_the_page_names(pool: PgPool) {
    let app = app(&pool);
    let (status, created) = call(
        &app,
        Method::POST,
        "/apps",
        "alice",
        Some(json!({
            "name": "Sales",
            "sharing": "team",
            "source": {"html": "<p>x</p>"},
            "manifest": {
                "writes": [{"databaseId": INTAKE_DB, "tableIds": [INTAKE_TABLE]}],
                "actions": [{"name": "recordSale", "kind": "addRow",
                             "databaseId": INTAKE_DB, "tableId": INTAKE_TABLE,
                             "fixed": [{"columnId": NAME_COLUMN, "value": {"viewer": "email"}}]}],
            },
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();
    let (me_status, me) = call(&app, Method::GET, &format!("/apps/{id}/me"), "bob", None).await;
    allow(&app, &id, "bob", 1).await;
    // The page names Alice; the action takes no such input and is refused.
    let (forged, _) = call(
        &app,
        Method::POST,
        &format!("/apps/{id}/actions/recordSale"),
        "bob",
        Some(json!({"input": {"stylist": "macro|alice@test.com"}})),
    )
    .await;
    let (ran, ran_body) = call(
        &app,
        Method::POST,
        &format!("/apps/{id}/actions/recordSale"),
        "bob",
        Some(json!({"input": {}})),
    )
    .await;

    assert_eq!(me_status, StatusCode::OK, "{me}");
    assert_eq!(me["userId"], "macro|bob@test.com");
    assert_eq!(me["email"], "bob@test.com");
    assert_eq!(forged, StatusCode::BAD_REQUEST);
    assert_eq!(ran, StatusCode::OK, "{ran_body}");
    let written = WRITTEN.lock().expect("lock").clone();
    assert!(
        written.contains(&("macro|bob@test.com".to_owned(), "bob@test.com".to_owned())),
        "{written:?}"
    );
    assert!(!written.iter().any(|(_, text)| text == "alice@test.com"));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn an_agents_run_is_recorded_as_that_agent_acting_for_the_person(pool: PgPool) {
    use entity_access::domain::ports::EntityAccessService as _;

    let app = app(&pool);
    let (status, created) = call(
        &app,
        Method::POST,
        "/apps",
        "alice",
        Some(json!({
            "name": "Clients",
            "source": {"html": "<p>x</p>"},
            "manifest": {
                "writes": [{"databaseId": INTAKE_DB, "tableIds": [INTAKE_TABLE]}],
                "createTasks": true,
                "actions": [
                    {"name": "addClient", "kind": "addRow", "databaseId": INTAKE_DB,
                     "tableId": INTAKE_TABLE,
                     "inputs": [{"name": "client", "columnId": NAME_COLUMN, "required": true}]},
                    {"name": "followUp", "kind": "createTask",
                     "inputs": [{"name": "title", "field": "title", "required": true}]},
                ],
            },
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();
    let (service, access) = apps_service(&pool, AskedOwners::default());
    let alice = macro_user_id::user_id::MacroUserIdStr::try_from(ALICE.to_owned()).unwrap();
    let receipt = || async {
        access
            .generate_entity_access_receipt::<entity_access::domain::models::ViewAccessLevel>(
                &alice,
                None,
                &id,
                model_entity::EntityType::App,
            )
            .await
            .expect("receipt")
    };
    let agent = bot_id::BotId::new_from_uuid(Uuid::from_u128(0xa9e17));
    let input = |pairs: Value| crate::domain::models::RunAppAction {
        input: pairs.as_object().cloned().unwrap_or_default(),
    };

    service
        .run_action(receipt().await, "addClient", input(json!({"client": "by-agent"})), Some(agent))
        .await
        .expect("agent row");
    let task = service
        .run_action(receipt().await, "followUp", input(json!({"title": "Agent task"})), Some(agent))
        .await
        .expect("agent task");
    let (ran, _) = call(
        &app,
        Method::POST,
        &format!("/apps/{id}/actions/addClient"),
        "alice",
        Some(json!({"input": {"client": "by-alice"}})),
    )
    .await;

    assert_eq!(ran, StatusCode::OK);
    let by = WRITTEN_BY.lock().expect("lock").clone();
    assert!(by.contains(&("by-agent".to_owned(), Some(agent))), "{by:?}");
    // The person's own press records no agent.
    assert!(by.contains(&("by-alice".to_owned(), None)), "{by:?}");
    assert_eq!(
        task.task_id.as_deref(),
        Some(format!("{ALICE}:Agent task:true:{agent}").as_str())
    );
}

/// Dana, a teammate of Alice's on team A, and Alice's direct message with
/// her; answers the message's channel id.
async fn dana_in_a_direct_message_with_alice(pool: &PgPool, dana: &str) -> Uuid {
    sqlx::query(
        "INSERT INTO macro_user (id, username, email, stripe_customer_id)
         VALUES ($1, $2, $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(dana.trim_start_matches("macro|"))
    .bind(format!("stripe-{dana}"))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO \"User\" (id, email, \"organizationId\", macro_user_id)
         SELECT $1, email, 1, id FROM macro_user WHERE email = $2",
    )
    .bind(dana)
    .bind(dana.trim_start_matches("macro|"))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO team_user (team_id, user_id, team_role) VALUES ($1, $2, 'member')")
        .bind(TEAM_A)
        .bind(dana)
        .execute(pool)
        .await
        .unwrap();
    let dm = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO comms_channels (id, channel_type, owner_id) VALUES ($1, 'direct_message', $2)",
    )
    .bind(dm)
    .bind(ALICE)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO comms_channel_participants (channel_id, user_id, role)
         VALUES ($1, $2, 'owner'), ($1, $3, 'member')",
    )
    .bind(dm)
    .bind(ALICE)
    .bind(dana)
    .execute(pool)
    .await
    .unwrap();
    dm
}

/// Alice's owner receipt on app `id`.
async fn alices_owner_receipt(
    access: &EntityAccessServiceImpl<PgAccessRepository>,
    id: &str,
) -> entity_access::domain::models::EntityAccessReceipt<
    entity_access::domain::models::OwnerAccessLevel,
> {
    use entity_access::domain::ports::EntityAccessService as _;
    let alice = macro_user_id::user_id::MacroUserIdStr::parse_from_str(ALICE).unwrap();
    access
        .generate_entity_access_receipt(&alice, None, id, model_entity::EntityType::App)
        .await
        .expect("alice owns the app")
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_share_during_an_edit_grants_only_what_the_saved_manifest_needs(pool: PgPool) {
    use crate::domain::models::{AppManifest, ChannelShare, DataShareLevel};

    seed_databases(&pool).await;
    let dm = dana_in_a_direct_message_with_alice(&pool, "macro|dana-edit@test.com").await;
    let (service, access) = apps_service(&pool, AskedOwners::default());
    let app = app(&pool);
    let (status, created) = call(
        &app,
        Method::POST,
        "/apps",
        "alice",
        Some(json!({
            "name": "Intake board",
            "sharing": "private",
            "source": {"html": "<p>one</p>"},
            "manifest": {"reads": [declared(INTAKE_DB, INTAKE_TABLE)]},
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();
    let app_id: Uuid = id.parse().unwrap();
    let receipt = alices_owner_receipt(&access, &id).await;

    // An edit in flight, as add_version makes it: it holds the app's row
    // and saves a version that declares no data at all.
    let mut edit = pool.begin().await.unwrap();
    sqlx::query("UPDATE app_entities SET current_version = 2 WHERE id = $1")
        .bind(app_id)
        .execute(&mut *edit)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO app_versions (app_id, version, html, css, js, queries, manifest, note, created_by)
         VALUES ($1, 2, '<p>two</p>', '', '', '[]', $2, 'no data', $3)",
    )
    .bind(app_id)
    .bind(serde_json::to_value(AppManifest::default()).unwrap())
    .bind(ALICE)
    .execute(&mut *edit)
    .await
    .unwrap();
    let sharing = tokio::spawn(async move {
        service
            .share_with_channels(
                receipt,
                vec![ChannelShare {
                    channel_id: dm,
                    level: Some(DataShareLevel::View),
                }],
            )
            .await
    });
    edit.commit().await.unwrap();
    let shared = sharing.await.unwrap().expect("the owner shares it");
    let intake_grants: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM entity_access WHERE entity_id = $1 AND source_id = $2",
    )
    .bind(INTAKE_DB)
    .bind(dm.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();

    // The share waited for the edit and read the version it saved, which
    // needs no database: none was shared.
    assert!(shared.shared_data.is_empty(), "{shared:?}");
    assert_eq!(intake_grants, 0);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_teammate_leaving_the_team_during_a_share_is_never_granted(pool: PgPool) {
    use crate::domain::models::{ChannelShare, DataShareLevel};

    const DANA: &str = "macro|dana-leaves@test.com";
    let dm = dana_in_a_direct_message_with_alice(&pool, DANA).await;
    let (service, access) = apps_service(&pool, AskedOwners::default());
    let app = app(&pool);
    let id = team_app(&app).await;
    let receipt = alices_owner_receipt(&access, &id).await;

    // Dana is leaving the team while Alice shares the app with her.
    let mut leave = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM team_user WHERE team_id = $1 AND user_id = $2")
        .bind(TEAM_A)
        .bind(DANA)
        .execute(&mut *leave)
        .await
        .unwrap();
    let sharing = tokio::spawn(async move {
        service
            .share_with_channels(
                receipt,
                vec![ChannelShare {
                    channel_id: dm,
                    level: Some(DataShareLevel::View),
                }],
            )
            .await
    });
    leave.commit().await.unwrap();
    let shared = sharing.await.unwrap();
    let app_grants: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM entity_access WHERE entity_type = 'app' AND source_id = $1",
    )
    .bind(dm.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();

    assert!(matches!(shared, Err(AppError::Invalid(_))), "{shared:?}");
    assert_eq!(app_grants, 0);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn shares_naming_the_same_channels_in_opposite_orders_both_finish(pool: PgPool) {
    use crate::domain::models::{ChannelShare, DataShareLevel};

    seed_databases(&pool).await;
    let with_dana = dana_in_a_direct_message_with_alice(&pool, "macro|dana-order@test.com").await;
    // A second channel of Alice's, with Bob.
    let with_bob = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO comms_channels (id, channel_type, owner_id) VALUES ($1, 'private', $2)",
    )
    .bind(with_bob)
    .bind(ALICE)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO comms_channel_participants (channel_id, user_id, role)
         VALUES ($1, $2, 'owner'), ($1, $3, 'member')",
    )
    .bind(with_bob)
    .bind(ALICE)
    .bind(BOB)
    .execute(&pool)
    .await
    .unwrap();
    let (service, access) = apps_service(&pool, AskedOwners::default());
    let app = app(&pool);
    // Two apps over the same database, so both shares lock its row too.
    let mut ids = Vec::new();
    for name in ["Intake one", "Intake two"] {
        let (status, created) = call(
            &app,
            Method::POST,
            "/apps",
            "alice",
            Some(json!({
                "name": name,
                "sharing": "private",
                "source": {"html": "<p>x</p>"},
                "manifest": {"reads": [declared(INTAKE_DB, INTAKE_TABLE)]},
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        ids.push(created["id"].as_str().unwrap().to_owned());
    }
    let share = |channels: [Uuid; 2]| {
        channels
            .into_iter()
            .map(|channel_id| ChannelShare {
                channel_id,
                level: Some(DataShareLevel::View),
            })
            .collect::<Vec<_>>()
    };
    let first = alices_owner_receipt(&access, &ids[0]).await;
    let second = alices_owner_receipt(&access, &ids[1]).await;

    let (one, two) = tokio::join!(
        service.share_with_channels(first, share([with_dana, with_bob])),
        service.share_with_channels(second, share([with_bob, with_dana])),
    );
    let intake_grants: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM entity_access WHERE entity_id = $1 AND source_type = 'channel'",
    )
    .bind(INTAKE_DB)
    .fetch_one(&pool)
    .await
    .unwrap();

    let one = one.expect("the first share finishes");
    let two = two.expect("the second share finishes");
    assert_eq!(one.shared_data.len(), 2, "{one:?}");
    assert_eq!(two.shared_data.len(), 2, "{two:?}");
    assert_eq!(intake_grants, 2);
}
