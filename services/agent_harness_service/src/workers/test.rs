use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use entity_access::domain::service::EntityAccessServiceImpl;
use entity_access::outbound::PgAccessRepository;
use macro_authorization::{
    InternalAuthConfig, MacroAuthorizationServiceImpl, NoBotAuthorizer, NoUserApiKeyAuthorizer,
    NoopMacroAuthJwtValidator,
};
use tower::ServiceExt;
use workspace_apps::domain::models::{AppDataError, AppRows, OpenableDatabase, RowWrite};
use workspace_apps::domain::ports::AppData;

use super::*;

#[derive(Clone)]
struct NoData;

impl AppData for NoData {
    async fn openable_databases(
        &self,
        _user: &MacroUserIdStr<'static>,
    ) -> Result<Vec<OpenableDatabase>, rootcause::Report> {
        Ok(Vec::new())
    }

    async fn read_rows(
        &self,
        _user: &MacroUserIdStr<'static>,
        _database: Uuid,
        _tables: &[Uuid],
        _sql: &str,
    ) -> Result<AppRows, AppDataError> {
        Err(AppDataError::Refused("no data".to_owned()))
    }

    async fn write_row(
        &self,
        _user: &MacroUserIdStr<'static>,
        _acting_bot: Option<bot_id::BotId>,
        _database: Uuid,
        _write: RowWrite,
    ) -> Result<Option<Uuid>, AppDataError> {
        Err(AppDataError::Refused("no data".to_owned()))
    }
}

/// The public routes, over a pool that never connects: the requests below
/// must be answered by routing alone.
fn public() -> Router {
    let pool = sqlx::PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap();
    let access = Arc::new(EntityAccessServiceImpl::new(PgAccessRepository::new(
        pool.clone(),
    )));
    let authorization = MacroAuthorizationState::new(Arc::new(MacroAuthorizationServiceImpl::new(
        NoopMacroAuthJwtValidator,
        InternalAuthConfig {
            api_key: "workers-test-internal-key".to_owned(),
            default_user_id: None,
        },
        NoBotAuthorizer,
        NoUserApiKeyAuthorizer,
    )));
    let runs = Arc::new(WorkerRunServiceImpl::new(
        PgWorkerRepo::new(pool.clone()),
        PgRunRepo::new(pool.clone()),
        access.clone(),
        NoData,
        Arc::new(workspace_workers::domain::run::ports::RefuseEveryRun),
        Arc::new(ProcessRunTokens::new()),
        Arc::new(NoSandbox),
    ));
    let hooks = Arc::new(
        workspace_workers::domain::webhook::service::WorkerWebhookServiceImpl::new(
            PgWorkerRepo::new(pool.clone()),
            workspace_workers::outbound::pg_webhook_repo::PgWebhookRepo::new(
                pool.clone(),
                Arc::new(custom_connections::domain::ports::NoSealer),
            ),
            access.clone(),
            runs.clone(),
        ),
    );
    public_router(
        pool,
        access,
        NoData,
        runs,
        hooks,
        authorization,
        Arc::new(custom_connections::domain::ports::NoSealer),
        Arc::new(custom_connections::domain::ports::NoConnections),
        Arc::new(workspace_workers::domain::run::ports::NoCrm),
        // CUSTOM_CONNECTIONS_FOR_ALL off: the routes as before the switch.
        false,
    )
}

/// The run-call routes are never on the public listener: their paths match
/// no public route, so they answer 404 before any credential is read.
#[tokio::test]
async fn the_public_routes_hold_no_run_calls() {
    let run = Uuid::now_v7();
    for call in [
        "rows/read",
        "rows/add",
        "rows/update",
        "rows/upsert",
        "fetch",
    ] {
        let response = public()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/workers/runs/{run}/{call}"))
                    .header("content-type", "application/json")
                    .header("authorization", "Bearer anything")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{call}");
    }
    // The people-facing routes are there, behind authentication.
    let response = public()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/workers")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let response = public()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/custom-connections")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// The webhook call route is public: it answers with no credential, from
/// its own handler (a missing route answers an empty 404), while managing a
/// webhook takes one.
#[tokio::test]
async fn the_webhook_call_route_is_public_and_its_management_is_not() {
    let response = public()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workers/hooks/mwkh_not-a-token")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = axum::body::to_bytes(response.into_body(), 1024)
        .await
        .unwrap();
    assert_eq!(&body[..], br#"{"message":"not found"}"#);

    let worker = Uuid::now_v7();
    for (method, path) in [
        (Method::GET, format!("/workers/{worker}/webhook")),
        (Method::POST, format!("/workers/{worker}/webhook")),
        (Method::DELETE, format!("/workers/{worker}/webhook")),
        (Method::POST, format!("/workers/{worker}/webhook/rotate")),
    ] {
        let response = public()
            .oneshot(
                Request::builder()
                    .method(method.clone())
                    .uri(&path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "{method} {path}"
        );
    }
}

#[test]
fn run_calls_listen_on_loopback_only() {
    assert!(private_address().ip().is_loopback());
}

#[tokio::test]
async fn the_private_listener_binds_loopback_and_its_url_names_that_address() {
    let listener = tokio::net::TcpListener::bind(private_address())
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    assert!(address.ip().is_loopback());
    assert_ne!(address.port(), 0);
}

fn request() -> MeterRequest {
    MeterRequest {
        caller: MacroUserIdStr::try_from("macro|alice@test.com".to_owned()).unwrap(),
        team_id: None,
        worker_id: Uuid::now_v7(),
        run_id: Uuid::now_v7(),
        profile: workspace_workers::domain::run::models::RunProfile::Interactive,
        unattended: false,
    }
}

/// A fake authentication service: the import check answers `import`
/// (`None` fails it), and the AI credit check, which the meter must never
/// use, answers prepaid_required and counts its calls.
async fn platform(
    import: Option<serde_json::Value>,
) -> (Arc<AuthServiceClient>, Arc<std::sync::atomic::AtomicUsize>) {
    platform_with_staff(import, Some(false)).await
}

/// As [`platform`], with the staff check answering `staff` (`None` fails it).
/// The returned counter counts AI credit checks.
async fn platform_with_staff(
    import: Option<serde_json::Value>,
    staff: Option<bool>,
) -> (Arc<AuthServiceClient>, Arc<std::sync::atomic::AtomicUsize>) {
    use axum::routing::post;
    let ai_checks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = ai_checks.clone();
    let app = Router::new()
        .route(
            "/internal/amalgament/staff/check",
            post(move || async move {
                match staff {
                    Some(staff) => (StatusCode::OK, axum::Json(serde_json::json!({ "staff": staff }))),
                    None => (
                        StatusCode::SERVICE_UNAVAILABLE,
                        axum::Json(serde_json::json!({"message": "platform down"})),
                    ),
                }
            }),
        )
        .route(
            "/internal/amalgament/imports/check",
            post(move || async move {
                match import {
                    Some(answer) => (StatusCode::OK, axum::Json(answer)),
                    None => (
                        StatusCode::SERVICE_UNAVAILABLE,
                        axum::Json(serde_json::json!({"message": "platform down"})),
                    ),
                }
            }),
        )
        .route(
            "/internal/amalgament/credits/check",
            post(move || async move {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                axum::Json(serde_json::json!({"linked": true, "allowed": false, "reason": "prepaid_required"}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (
        Arc::new(AuthServiceClient::new(
            "internal-test-key".to_owned(),
            format!("http://{address}"),
        )),
        ai_checks,
    )
}

#[tokio::test]
async fn a_worker_runs_on_a_past_purchase_and_never_asks_the_ai_check() {
    let cases = [
        (
            Some(serde_json::json!({"linked": true, "purchased": true})),
            MeterVerdict::Run { charge: None },
        ),
        (
            Some(serde_json::json!({"linked": true, "purchased": false})),
            MeterVerdict::Refused(MeterRefusal::NoCredit),
        ),
        (
            Some(serde_json::json!({"linked": false})),
            MeterVerdict::Refused(MeterRefusal::NotLinked),
        ),
        (None, MeterVerdict::Refused(MeterRefusal::Unavailable)),
    ];
    for (answer, expected) in cases {
        let (client, ai_checks) = platform(answer.clone()).await;
        let verdict = PurchaseCheckMeter::new(Some(client))
            .admit(&request())
            .await
            .unwrap();
        assert_eq!(verdict, expected, "{answer:?}");
        // Prepaid AI (the AI check answering prepaid_required) never
        // touches workers: the meter does not ask it.
        assert_eq!(ai_checks.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn a_host_without_the_platform_runs_nothing() {
    assert_eq!(
        PurchaseCheckMeter::new(None)
            .admit(&request())
            .await
            .unwrap(),
        MeterVerdict::Refused(MeterRefusal::NotLinked)
    );
}

#[test]
fn a_routine_shows_refusals_and_fails_on_errors() {
    assert_eq!(
        routine_error(WorkerError::Paused).unwrap(),
        WorkerRunEnd::NotCompleted("workers are paused for this team".to_owned())
    );
    assert!(
        routine_error(WorkerError::Internal(
            rootcause::report!("db down").into_dynamic()
        ))
        .is_err()
    );
}

/// Listed staff run workers as themselves in any workspace: admitted with no
/// charge, without asking the organization's purchase or credit standing. A
/// staff check that fails falls through to the purchase check.
#[tokio::test]
async fn listed_staff_run_workers_without_the_organizations_purchase() {
    // Staff in an organization that never bought credits: runs, where the
    // purchase check alone would refuse; the AI check is never asked.
    let (client, ai_checks) = platform_with_staff(
        Some(serde_json::json!({"linked": true, "purchased": false})),
        Some(true),
    )
    .await;
    assert_eq!(
        PurchaseCheckMeter::new(Some(client))
            .admit(&request())
            .await
            .unwrap(),
        MeterVerdict::Run { charge: None }
    );
    assert_eq!(ai_checks.load(std::sync::atomic::Ordering::SeqCst), 0);

    // Staff check down: the purchase check decides, as before.
    for (import, expected) in [
        (
            serde_json::json!({"linked": true, "purchased": false}),
            MeterVerdict::Refused(MeterRefusal::NoCredit),
        ),
        (
            serde_json::json!({"linked": true, "purchased": true}),
            MeterVerdict::Run { charge: None },
        ),
    ] {
        let (client, _) = platform_with_staff(Some(import), None).await;
        assert_eq!(
            PurchaseCheckMeter::new(Some(client))
                .admit(&request())
                .await
                .unwrap(),
            expected
        );
    }
}
