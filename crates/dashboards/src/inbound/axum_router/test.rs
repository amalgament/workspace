//! The dashboards API end to end on a migrated database: real access
//! checks, the real repository, and widget queries through the real Soup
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
use crate::domain::service::DashboardServiceImpl;
use crate::outbound::pg_dashboard_repo::PgDashboardRepo;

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

fn app(pool: &PgPool) -> axum::Router {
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
    let service = Arc::new(DashboardServiceImpl::new(
        PgDashboardRepo::new(pool.clone()),
        access.clone(),
        Arc::new(WorkspaceQueryImpl::new(soup)),
    ));
    let authorization = MacroAuthorizationState::new(Arc::new(MacroAuthorizationServiceImpl::new(
        Tokens,
        InternalAuthConfig {
            api_key: "dashboards-router-internal-key".to_string(),
            default_user_id: None,
        },
        NoBotAuthorizer,
        NoUserApiKeyAuthorizer,
    )));
    Router::new().nest(
        "/dashboards",
        dashboards_router(DashboardsRouterState::new(service, access, authorization)),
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

fn task_count_widget() -> Value {
    json!({
        "id": "0b000000-0000-0000-0000-000000000001",
        "title": "Tasks",
        "display": "number",
        "query": {"source": {"kind": "tasks"}, "query": {"kind": "count"}},
    })
}

fn task_titles(widget: &Value) -> Vec<String> {
    let mut titles: Vec<String> = widget["outcome"]["result"]["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| record["title"].as_str().unwrap().to_owned())
        .collect();
    titles.sort();
    titles
}

/// Alice makes a team dashboard with one task-count widget.
async fn team_dashboard(app: &axum::Router) -> String {
    let (status, created) = call(
        app,
        Method::POST,
        "/dashboards",
        "alice",
        Some(json!({"name": "Team work", "sharing": "team"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();
    let (status, updated) = call(
        app,
        Method::PATCH,
        &format!("/dashboards/{id}"),
        "alice",
        Some(json!({"widgets": [task_count_widget()]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    id
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn each_viewer_sees_only_the_records_they_may_open(pool: PgPool) {
    let app = app(&pool);
    let id = team_dashboard(&app).await;

    let (status, alice) = call(
        &app,
        Method::GET,
        &format!("/dashboards/{id}"),
        "alice",
        None,
    )
    .await;
    let (bob_status, bob) =
        call(&app, Method::GET, &format!("/dashboards/{id}"), "bob", None).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(alice["access"], "owner");
    assert_eq!(alice["widgets"][0]["outcome"]["status"], "ready");
    assert_eq!(
        alice["widgets"][0]["outcome"]["result"]["value"]["value"],
        3.0
    );
    assert_eq!(
        task_titles(&alice["widgets"][0]),
        vec!["alice old task", "alice task", "team A task"]
    );
    assert!(alice["widgets"][0]["outcome"]["result"]["asOf"].is_string());
    // Bob views the same widget and counts his own tasks, never Alice's.
    assert_eq!(bob_status, StatusCode::OK);
    assert_eq!(bob["access"], "view");
    assert_eq!(
        task_titles(&bob["widgets"][0]),
        vec!["bob private task", "team A task"]
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn another_team_never_reads_the_dashboard_even_with_a_grant(pool: PgPool) {
    let app = app(&pool);
    let id = team_dashboard(&app).await;

    let (no_grant, _) = call(
        &app,
        Method::GET,
        &format!("/dashboards/{id}"),
        "carol",
        None,
    )
    .await;
    sqlx::query(
        "INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level)
         VALUES ($1::uuid, 'dashboard', 'macro|carol@test.com', 'user', 'view')",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .unwrap();
    let (granted, body) = call(
        &app,
        Method::GET,
        &format!("/dashboards/{id}"),
        "carol",
        None,
    )
    .await;
    let (_, listed) = call(&app, Method::GET, "/dashboards", "carol", None).await;

    assert_eq!(no_grant, StatusCode::UNAUTHORIZED);
    assert_eq!(granted, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "other_team");
    assert_eq!(listed, json!([]));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn viewers_cannot_edit_share_or_delete(pool: PgPool) {
    let app = app(&pool);
    let id = team_dashboard(&app).await;
    let path = format!("/dashboards/{id}");

    let (edit, _) = call(
        &app,
        Method::PATCH,
        &path,
        "bob",
        Some(json!({"name": "Mine"})),
    )
    .await;
    let (delete, _) = call(&app, Method::DELETE, &path, "bob", None).await;
    sqlx::query(
        "INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level)
         VALUES ($1::uuid, 'dashboard', 'macro|bob@test.com', 'user', 'edit')",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .unwrap();
    let (rename, renamed) = call(
        &app,
        Method::PATCH,
        &path,
        "bob",
        Some(json!({"name": "Renamed"})),
    )
    .await;
    let (share, shared) = call(
        &app,
        Method::PATCH,
        &path,
        "bob",
        Some(json!({"sharing": "private"})),
    )
    .await;

    assert_eq!(edit, StatusCode::UNAUTHORIZED);
    assert_eq!(delete, StatusCode::UNAUTHORIZED);
    assert_eq!(rename, StatusCode::OK);
    assert_eq!(renamed["name"], "Renamed");
    // Sharing is the owner's alone, even for an editor.
    assert_eq!(share, StatusCode::FORBIDDEN);
    assert_eq!(shared["code"], "forbidden");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn the_owner_unshares_and_deletes(pool: PgPool) {
    let app = app(&pool);
    let id = team_dashboard(&app).await;
    let path = format!("/dashboards/{id}");

    let (_, listed) = call(&app, Method::GET, "/dashboards", "bob", None).await;
    let (unshare, unshared) = call(
        &app,
        Method::PATCH,
        &path,
        "alice",
        Some(json!({"sharing": "private"})),
    )
    .await;
    let (bob_after, _) = call(&app, Method::GET, &path, "bob", None).await;
    let (delete, _) = call(&app, Method::DELETE, &path, "alice", None).await;
    let (gone, _) = call(&app, Method::GET, &path, "alice", None).await;
    let grants: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM entity_access WHERE entity_id = $1::uuid AND entity_type = 'dashboard'",
    )
    .bind(&id)
    .fetch_one(&pool)
    .await
    .unwrap();

    assert_eq!(listed[0]["id"], id);
    assert_eq!(unshare, StatusCode::OK);
    assert_eq!(unshared["sharing"], "private");
    assert_eq!(bob_after, StatusCode::UNAUTHORIZED);
    assert_eq!(delete, StatusCode::NO_CONTENT);
    assert_eq!(gone, StatusCode::UNAUTHORIZED);
    assert_eq!(grants, 0);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn an_invalid_widget_is_refused_and_nothing_is_stored(pool: PgPool) {
    let app = app(&pool);
    let id = team_dashboard(&app).await;
    let path = format!("/dashboards/{id}");

    let (status, body) = call(
        &app,
        Method::PATCH,
        &path,
        "alice",
        Some(json!({"widgets": [{
            "id": "0b000000-0000-0000-0000-000000000002",
            "title": "Too long a list",
            "display": "list",
            "query": {"source": {"kind": "tasks"}, "query": {"kind": "list", "limit": 200}},
        }]})),
    )
    .await;
    let (_, stored) = call(&app, Method::GET, &path, "alice", None).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "invalid");
    assert_eq!(stored["widgets"][0]["widget"]["title"], "Tasks");
}
