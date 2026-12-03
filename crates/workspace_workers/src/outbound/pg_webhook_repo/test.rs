//! A worker's webhook on a migrated database, called over HTTP: real access
//! checks, the real worker, run and webhook repositories, the real run
//! service and tokens, with a sandbox that hands each program to the test.
//! Alice owns team A, Bob is a member, Sam is a support seat on team A.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use entity_access::domain::service::EntityAccessServiceImpl;
use entity_access::outbound::PgAccessRepository;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::user_id::MacroUserIdStr;
use rootcause::Report;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;
use workspace_apps::domain::models::{AppDataError, AppRows, OpenableDatabase, RowWrite};
use workspace_apps::domain::ports::AppData;

use super::*;
use crate::domain::models::{
    CreateWorker, WorkerConsent, WorkerError, WorkerManifest, WorkerSharing,
};
use crate::domain::ports::{WorkerRepo, WorkerService};
use crate::domain::run::models::{
    MeterRequest, MeterVerdict, ProgramRun, RunAs, RunStatus, RunTrigger, StartRun,
};
use crate::domain::run::ports::{Program, ProgramRunner, WorkerRunMeter, WorkerRunService};
use crate::domain::run::service::WorkerRunServiceImpl;
use crate::domain::service::WorkerServiceImpl;
use crate::domain::webhook::models::{IncomingCall, MAX_WEBHOOK_BODY_BYTES};
use crate::domain::webhook::ports::WorkerWebhookService;
use crate::domain::webhook::service::WorkerWebhookServiceImpl;
use crate::inbound::webhook_router::{WorkerWebhookCallsState, worker_webhook_calls_router};
use crate::outbound::pg_run_repo::PgRunRepo;
use crate::outbound::pg_worker_repo::PgWorkerRepo;
use crate::outbound::run_tokens::ProcessRunTokens;

/// Bodies sealed as in production, under a local key.
fn sealer() -> Arc<dyn custom_connections::domain::ports::SecretSealer> {
    Arc::new(custom_connections::outbound::aes_gcm_sealer::AesGcmSealer::new(&[4; 32]))
}

const TEAM_A: Uuid = Uuid::from_u128(0xa000_0000_0000_0000_0000_0000_0000_000a);

fn user(name: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from(format!("macro|{name}@test.com")).unwrap()
}

/// No databases: the worker below declares none.
struct NoData;

impl AppData for NoData {
    async fn openable_databases(
        &self,
        _user: &MacroUserIdStr<'static>,
    ) -> Result<Vec<OpenableDatabase>, Report> {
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

/// Runs everything, charging nothing.
struct Free;

#[async_trait]
impl WorkerRunMeter for Free {
    async fn admit(&self, _request: &MeterRequest) -> Result<MeterVerdict, Report> {
        Ok(MeterVerdict::Run { charge: None })
    }

    async fn finish(
        &self,
        _caller: &MacroUserIdStr<'static>,
        _charge: Option<Uuid>,
        _ran: bool,
    ) -> Result<(), Report> {
        Ok(())
    }
}

/// Hands each program to the test and succeeds.
struct Sandbox {
    started: mpsc::UnboundedSender<Program>,
}

#[async_trait]
impl ProgramRunner for Sandbox {
    async fn run(&self, program: Program, _cancel: CancellationToken) -> ProgramRun {
        let _ = self.started.send(program);
        ProgramRun {
            started: true,
            status: RunStatus::Succeeded,
            result: None,
            error: None,
            logs: String::new(),
        }
    }
}

type Access = EntityAccessServiceImpl<PgAccessRepository>;
type Runs = WorkerRunServiceImpl<PgWorkerRepo, PgRunRepo, Access, NoData>;
type Hooks = WorkerWebhookServiceImpl<PgWorkerRepo, PgWebhookRepo, Access, Runs>;

struct Setup {
    pool: PgPool,
    workers: WorkerServiceImpl<PgWorkerRepo, Access, NoData>,
    runs: Arc<Runs>,
    hooks: Arc<Hooks>,
    app: Router,
    started: tokio::sync::Mutex<mpsc::UnboundedReceiver<Program>>,
    worker: Uuid,
}

async fn setup_with(pool: &PgPool, calls_per_minute: Option<i32>) -> Setup {
    setup_sealed(pool, calls_per_minute, sealer()).await
}

async fn setup_sealed(
    pool: &PgPool,
    calls_per_minute: Option<i32>,
    sealer: Arc<dyn custom_connections::domain::ports::SecretSealer>,
) -> Setup {
    let access = Arc::new(EntityAccessServiceImpl::new(PgAccessRepository::new(
        pool.clone(),
    )));
    let (sender, receiver) = mpsc::unbounded_channel();
    let runs = Arc::new(WorkerRunServiceImpl::new(
        PgWorkerRepo::new(pool.clone()),
        PgRunRepo::new(pool.clone()),
        access.clone(),
        NoData,
        Arc::new(Free),
        Arc::new(ProcessRunTokens::new()),
        Arc::new(Sandbox { started: sender }),
    ));
    let mut hooks = WorkerWebhookServiceImpl::new(
        PgWorkerRepo::new(pool.clone()),
        PgWebhookRepo::new(pool.clone(), sealer),
        access.clone(),
        runs.clone(),
    );
    if let Some(calls) = calls_per_minute {
        hooks = hooks.with_calls_per_minute(calls);
    }
    let hooks = Arc::new(hooks);
    let app = Router::new().nest(
        "/workers",
        worker_webhook_calls_router(WorkerWebhookCallsState::new(hooks.clone())),
    );
    let workers = WorkerServiceImpl::new(PgWorkerRepo::new(pool.clone()), access, NoData);
    let worker = workers
        .create(
            user("alice"),
            CreateWorker {
                name: "Lead intake".to_owned(),
                source: "export async function main({input}) { return input; }".to_owned(),
                manifest: WorkerManifest::default(),
                sharing: Some(WorkerSharing::Team),
                note: None,
            },
        )
        .await
        .unwrap()
        .id;
    Setup {
        pool: pool.clone(),
        workers,
        runs,
        hooks,
        app,
        started: tokio::sync::Mutex::new(receiver),
        worker,
    }
}

fn incoming(body: &str, key: Option<&str>) -> IncomingCall {
    IncomingCall {
        content_type: "application/json".to_owned(),
        raw_body: body.to_owned(),
        headers: json!({"x-signature": "sha256=feedface"}),
        header_key: key.map(str::to_owned),
    }
}

async fn status_json(setup: &Setup) -> Value {
    serde_json::to_value(
        setup
            .hooks
            .status(setup.worker, user("alice"))
            .await
            .unwrap(),
    )
    .unwrap()
}

async fn setup(pool: &PgPool) -> Setup {
    setup_with(pool, None).await
}

impl Setup {
    /// Alice approves the worker's current version to run on its own.
    async fn approve(&self, who: &str) {
        let version = PgWorkerRepo::new(self.pool.clone())
            .get(self.worker)
            .await
            .unwrap()
            .unwrap()
            .worker
            .current_version;
        PgWorkerRepo::new(self.pool.clone())
            .set_consent(
                self.worker,
                &user(who),
                &WorkerConsent {
                    rights: WorkerManifest::default().rights(),
                    approved_version: Some(version),
                },
            )
            .await
            .unwrap();
    }

    async fn call(
        &self,
        token: &str,
        content_type: Option<&str>,
        body: &str,
    ) -> (StatusCode, Value) {
        self.call_with(token, &[], content_type, body).await
    }

    async fn call_with(
        &self,
        token: &str,
        extra: &[(&str, &str)],
        content_type: Option<&str>,
        body: &str,
    ) -> (StatusCode, Value) {
        let mut request = Request::post(format!("/workers/hooks/{token}"))
            .header("x-signature", "sha256=feedface")
            .header(header::COOKIE, "session=do-not-forward");
        for (name, value) in extra {
            request = request.header(*name, *value);
        }
        if let Some(content_type) = content_type {
            request = request.header(header::CONTENT_TYPE, content_type);
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::from(body.to_owned())).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn json(&self, token: &str, body: &str) -> (StatusCode, Value) {
        self.call(token, Some("application/json"), body).await
    }

    async fn run_rows(&self) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM worker_runs WHERE worker_id = $1")
            .bind(self.worker)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn outcome(&self) -> Option<String> {
        sqlx::query_scalar(
            "SELECT last_delivery_outcome FROM worker_webhooks
             WHERE worker_id = $1 AND revoked_at IS NULL",
        )
        .bind(self.worker)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// The next program the sandbox started.
    async fn next_program(&self) -> Program {
        let mut started = self.started.lock().await;
        tokio::time::timeout(std::time::Duration::from_secs(10), started.recv())
            .await
            .expect("a run started")
            .unwrap()
    }

    async fn runs_started(&self) -> usize {
        let mut started = self.started.lock().await;
        let mut count = 0;
        while started.try_recv().is_ok() {
            count += 1;
        }
        count
    }

    /// The worker's call records, oldest first: outcome, run, raw body.
    async fn records(&self) -> Vec<(String, Option<Uuid>, Option<String>)> {
        sqlx::query_as(
            "SELECT outcome, run_id, encode(sealed_payload, 'base64') FROM worker_webhook_deliveries
             WHERE worker_id = $1 ORDER BY received_at, id",
        )
        .bind(self.worker)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    /// One record: outcome, raw body, deferrals, whether it holds its key.
    async fn delivery(&self, id: Uuid) -> (String, Option<String>, i16, bool) {
        sqlx::query_as(
            "SELECT outcome, encode(sealed_payload, 'base64'), deferrals, claims_key
             FROM worker_webhook_deliveries
             WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// Take a call and run its run to the end, as the pump does.
    async fn accept_and_run(&self, token: &str, body: &str, key: Option<&str>) -> Uuid {
        let accepted = self.hooks.accept(token, incoming(body, key)).await.unwrap();
        let leased = self
            .hooks
            .take(accepted.delivery_id)
            .await
            .unwrap()
            .unwrap();
        self.hooks.run(leased).await.unwrap();
        accepted.delivery_id
    }

    fn nothing_started(&self) -> bool {
        self.started.try_lock().unwrap().try_recv().is_err()
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_call_answers_at_once_and_runs_as_the_owner_with_the_request(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    assert!(created.token.starts_with("mwkh_"));

    let (status, body) = setup
        .json(&created.token, r#"{"event":"lead.created","id":7}"#)
        .await;

    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let run_id: Uuid = body["runId"].as_str().unwrap().parse().unwrap();
    let program = setup.next_program().await;
    assert_eq!(program.run_id, run_id);
    assert_eq!(program.input["method"], "POST");
    assert_eq!(
        program.input["rawBody"],
        r#"{"event":"lead.created","id":7}"#
    );
    assert_eq!(
        program.input["body"],
        json!({"event": "lead.created", "id": 7})
    );
    assert_eq!(program.input["headers"]["x-signature"], "sha256=feedface");
    assert!(program.input["headers"].get("cookie").is_none());
    assert!(program.input["receivedAt"].is_string());
    let (trigger, run_as, profile, input): (String, String, String, Value) =
        sqlx::query_as("SELECT trigger, run_as, profile, input FROM worker_runs WHERE id = $1")
            .bind(run_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(trigger, "webhook");
    assert_eq!(run_as, "macro|alice@test.com");
    assert_eq!(profile, "long");
    // The run record keeps the body's outline, never the body.
    assert!(input.get("rawBody").is_none(), "{input}");
    assert!(input.get("body").is_none(), "{input}");
    assert!(input.get("headers").is_none(), "{input}");
    assert_eq!(input["size"], 31);
    assert_eq!(input["bodySha256"].as_str().unwrap().len(), 64, "{input}");
    assert_eq!(setup.outcome().await.as_deref(), Some("accepted"));
    let status = setup
        .hooks
        .status(setup.worker, user("alice"))
        .await
        .unwrap();
    assert!(status.enabled);
    assert!(status.webhook.unwrap().last_delivery_at.is_some());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn unknown_revoked_and_disabled_tokens_answer_alike(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.approve("alice").await;
    let revoked = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    setup
        .hooks
        .disable(setup.worker, user("alice"))
        .await
        .unwrap();
    let disabled = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    sqlx::query(
        "UPDATE worker_webhooks SET enabled = false WHERE worker_id = $1 AND revoked_at IS NULL",
    )
    .bind(setup.worker)
    .execute(&pool)
    .await
    .unwrap();
    let unknown = crate::domain::webhook::token::generate();

    let answers = [
        setup.json(&unknown, "{}").await,
        setup.json(&revoked.token, "{}").await,
        setup.json(&disabled.token, "{}").await,
        setup.json("mwkh_malformed", "{}").await,
    ];

    for answer in &answers {
        assert_eq!(answer, &answers[0]);
    }
    assert_eq!(answers[0].0, StatusCode::NOT_FOUND);
    assert_eq!(setup.run_rows().await, 0);
    assert!(setup.nothing_started());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn rotating_kills_the_old_token_at_once(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.approve("alice").await;
    let old = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();

    let new = setup
        .hooks
        .rotate(setup.worker, user("alice"))
        .await
        .unwrap();

    assert_ne!(old.token, new.token);
    assert_eq!(old.webhook.id, new.webhook.id);
    assert!(new.webhook.rotated_at.is_some());
    assert_eq!(setup.json(&old.token, "{}").await.0, StatusCode::NOT_FOUND);
    assert_eq!(setup.json(&new.token, "{}").await.0, StatusCode::ACCEPTED);
    setup.next_program().await;
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn oversize_bodies_and_other_types_are_refused_before_the_token(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    let huge = "x".repeat(MAX_WEBHOOK_BODY_BYTES + 1);

    assert_eq!(
        setup
            .call(&created.token, Some("text/plain"), &huge)
            .await
            .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    // A body with no length up front is cut off once it passes the cap.
    let streamed = Body::from_stream(futures::stream::iter(
        (0..5).map(|_| Ok::<_, std::io::Error>(vec![b'x'; MAX_WEBHOOK_BODY_BYTES / 4])),
    ));
    let response = setup
        .app
        .clone()
        .oneshot(
            Request::post(format!("/workers/hooks/{}", created.token))
                .header(header::CONTENT_TYPE, "text/plain")
                .body(streamed)
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        setup
            .call(&created.token, Some("application/xml"), "<a/>")
            .await
            .0,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    assert_eq!(
        setup.call(&created.token, None, "{}").await.0,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    // Refused before the token is looked at: an unknown one answers alike.
    assert_eq!(
        setup
            .call("mwkh_unknown", Some("application/xml"), "<a/>")
            .await
            .0,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    assert_eq!(setup.run_rows().await, 0);
    assert_eq!(setup.outcome().await, None);
    // Exactly the cap is taken.
    let at_cap = "x".repeat(MAX_WEBHOOK_BODY_BYTES);
    assert_eq!(
        setup
            .call(&created.token, Some("text/plain"), &at_cap)
            .await
            .0,
        StatusCode::ACCEPTED
    );
    setup.next_program().await;
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_version_its_owner_did_not_approve_never_runs(pool: PgPool) {
    let setup = setup(&pool).await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();

    // Writing the version (as the AI does for its person) never approves it.
    let (status, body) = setup.json(&created.token, "{}").await;

    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(setup.run_rows().await, 0);
    assert!(setup.nothing_started());
    assert_eq!(setup.outcome().await.as_deref(), Some("not_approved"));

    // Approval is per person: Bob approving does not let Alice's webhook run.
    setup.approve("bob").await;
    assert_eq!(
        setup.json(&created.token, "{}").await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(setup.run_rows().await, 0);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn the_run_itself_refuses_an_unapproved_current_version(pool: PgPool) {
    // A version that changes after the call was taken is refused by the run,
    // stored as a refused run, and never started.
    let setup = setup(&pool).await;
    let webhook_id = Uuid::now_v7();

    let run = setup
        .runs
        .run(
            setup.worker,
            RunAs::WebhookOwner {
                owner: user("alice"),
                webhook_id,
            },
            StartRun {
                program: crate::domain::run::models::RunProgram::default(),
                input: json!({"rawBody": "{}"}),
                trigger: RunTrigger::Webhook,
                depth: 0,
                version: None,
            },
        )
        .await
        .unwrap();

    assert_eq!(run.status, RunStatus::Refused);
    assert_eq!(run.trigger, RunTrigger::Webhook);
    assert!(setup.nothing_started());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_paused_team_takes_no_calls(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    PgWorkerRepo::new(pool.clone())
        .set_paused(TEAM_A, true, &user("alice"))
        .await
        .unwrap();

    let (status, body) = setup.json(&created.token, "{}").await;

    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["message"], "workers are paused for this team");
    assert_eq!(setup.run_rows().await, 0);
    assert!(setup.nothing_started());
    assert_eq!(setup.outcome().await.as_deref(), Some("paused"));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn calls_past_the_rate_answer_429(pool: PgPool) {
    let setup = setup_with(&pool, Some(3)).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();

    // Distinct bodies, so none is a repeat of another.
    for call in 0..3 {
        let body = format!(r#"{{"call":{call}}}"#);
        assert_eq!(
            setup.json(&created.token, &body).await.0,
            StatusCode::ACCEPTED
        );
    }
    let (status, _) = setup.json(&created.token, r#"{"call":3}"#).await;

    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    // A call past the cap writes nothing: no record, no outcome change.
    assert_eq!(setup.outcome().await.as_deref(), Some("accepted"));
    assert_eq!(setup.records().await.len(), 3);
    // A new minute takes calls again.
    sqlx::query(
        "UPDATE worker_webhooks SET window_started_at = now() - interval '61 seconds'
         WHERE worker_id = $1",
    )
    .bind(setup.worker)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        setup.json(&created.token, "{}").await.0,
        StatusCode::ACCEPTED
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn only_the_owner_or_a_team_admin_manages_it(pool: PgPool) {
    let setup = setup(&pool).await;
    // Bob, a member who can open the team worker, may not manage it.
    assert!(matches!(
        setup.hooks.enable(setup.worker, user("bob")).await,
        Err(WorkerError::Forbidden)
    ));
    assert!(matches!(
        setup.hooks.status(setup.worker, user("bob")).await,
        Err(WorkerError::Forbidden)
    ));
    // Carol, on another team, does not see it at all.
    assert!(matches!(
        setup.hooks.status(setup.worker, user("carol")).await,
        Err(WorkerError::NotFound)
    ));

    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    assert!(matches!(
        setup.hooks.enable(setup.worker, user("alice")).await,
        Err(WorkerError::Invalid(_))
    ));
    let status = setup
        .hooks
        .status(setup.worker, user("alice"))
        .await
        .unwrap();
    let shown = status.webhook.unwrap();
    // The display id is drawn apart from the token: no run of the token's
    // characters appears anywhere a status shows.
    assert_eq!(shown.display_id, created.webhook.display_id);
    assert_eq!(shown.display_id.len(), 8);
    let shown_json = serde_json::to_string(&status_json(&setup).await).unwrap();
    let secret = &created.token["mwkh_".len()..];
    for start in 0..=secret.len() - 6 {
        assert!(
            !shown_json.contains(&secret[start..start + 6]),
            "status shows token characters {}",
            &secret[start..start + 6]
        );
    }
    let stored: Vec<u8> =
        sqlx::query_scalar("SELECT token_hash FROM worker_webhooks WHERE id = $1")
            .bind(created.webhook.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        stored,
        crate::domain::webhook::token::hash(&created.token).to_vec()
    );
    // Opening the worker says a webhook is on, never its address.
    let receipt = entity_access::domain::models::EntityAccessReceipt::<
        entity_access::domain::models::ViewAccessLevel,
    >::try_new_authenticated_user(
        user("bob"),
        entity_access::domain::models::Entity {
            entity_id: setup.worker.to_string(),
            entity_type: model_entity::EntityType::Worker,
        },
        entity_access::domain::models::EntityPermission::AccessLevel {
            access_level: entity_access::domain::models::AccessLevel::View,
        },
    )
    .unwrap();
    assert!(setup.workers.get(receipt).await.unwrap().webhook_enabled);
}

/// Captures every log line written while it is the default subscriber.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn logs_hold_ids_and_sizes_never_the_token_headers_or_body(pool: PgPool) {
    // One process-wide subscriber: a scoped one misses events whose
    // callsites other tests' threads registered first.
    static CAPTURED: std::sync::OnceLock<Captured> = std::sync::OnceLock::new();
    let captured = CAPTURED
        .get_or_init(|| {
            let captured = Captured::default();
            let writer = captured.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::TRACE)
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish();
            tracing::subscriber::set_global_default(subscriber).unwrap();
            captured
        })
        .clone();
    let setup = setup(&pool).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    setup
        .hooks
        .rotate(setup.worker, user("alice"))
        .await
        .unwrap();
    let token = setup
        .hooks
        .rotate(setup.worker, user("alice"))
        .await
        .unwrap()
        .token;

    assert_eq!(
        setup
            .call_with(
                &token,
                &[("Idempotency-Key", "secret-key-value")],
                Some("application/json"),
                r#"{"ssn":"secret-body-value"}"#,
            )
            .await
            .0,
        StatusCode::ACCEPTED
    );
    setup.next_program().await;
    assert_eq!(
        setup.json(&created.token, "{}").await.0,
        StatusCode::NOT_FOUND
    );

    let logs = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("worker webhook call"), "{logs}");
    assert!(logs.contains(&setup.worker.to_string()), "{logs}");
    for secret in [
        token.as_str(),
        created.token.as_str(),
        &token["mwkh_".len()..],
        "secret-body-value",
        "secret-key-value",
        "feedface",
        "do-not-forward",
    ] {
        assert!(!logs.contains(secret), "logs hold {secret}: {logs}");
    }
    // An unknown token is answered without an error-level line.
    assert!(
        !logs
            .lines()
            .any(|line| line.contains("ERROR") && line.contains("workers.webhook_token_lookup")),
        "{logs}"
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_repeated_call_answers_the_original_run_and_starts_nothing(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    let key = [("Idempotency-Key", "evt-001")];

    let (first, original) = setup
        .call_with(&created.token, &key, Some("application/json"), r#"{"n":1}"#)
        .await;
    setup.next_program().await;
    // Same key, even with a different body: the sender's retry.
    let (second, repeat) = setup
        .call_with(&created.token, &key, Some("application/json"), r#"{"n":2}"#)
        .await;

    assert_eq!(first, StatusCode::ACCEPTED);
    assert_eq!(second, StatusCode::ACCEPTED);
    assert_eq!(repeat["runId"], original["runId"]);
    assert_eq!(repeat["duplicate"], true);
    assert_eq!(setup.run_rows().await, 1);
    assert_eq!(setup.runs_started().await, 0);
    let records = setup.records().await;
    let run: Uuid = original["runId"].as_str().unwrap().parse().unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].1, Some(run));
    // A repeat keeps its hash and size, never its body.
    assert_eq!(records[1], ("duplicate".to_owned(), Some(run), None));
    // Another key is a new call.
    let (_, other) = setup
        .call_with(
            &created.token,
            &[("X-Event-Id", "evt-002")],
            Some("application/json"),
            "{}",
        )
        .await;
    assert_ne!(other["runId"], original["runId"]);
    assert_eq!(other["duplicate"], false);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn two_identical_calls_at_once_start_one_run(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();

    // No idempotency header: the body names the call.
    let (one, two) = futures::join!(
        setup.json(&created.token, r#"{"lead":42}"#),
        setup.json(&created.token, r#"{"lead":42}"#),
    );

    assert_eq!(one.0, StatusCode::ACCEPTED);
    assert_eq!(two.0, StatusCode::ACCEPTED);
    assert_eq!(one.1["runId"], two.1["runId"]);
    assert_ne!(one.1["duplicate"], two.1["duplicate"]);
    setup.next_program().await;
    assert_eq!(setup.run_rows().await, 1);
    let outcomes: Vec<String> = setup.records().await.into_iter().map(|row| row.0).collect();
    assert_eq!(outcomes.len(), 2);
    assert_eq!(
        outcomes
            .iter()
            .filter(|outcome| *outcome == "duplicate")
            .count(),
        1
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn the_same_body_runs_again_after_ten_minutes(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    let (_, first) = setup.json(&created.token, r#"{"tick":1}"#).await;
    setup.next_program().await;
    sqlx::query(
        "UPDATE worker_webhook_deliveries SET received_at = now() - interval '11 minutes'
         WHERE worker_id = $1",
    )
    .bind(setup.worker)
    .execute(&pool)
    .await
    .unwrap();

    let (status, again) = setup.json(&created.token, r#"{"tick":1}"#).await;

    assert_eq!(status, StatusCode::ACCEPTED);
    assert_ne!(again["runId"], first["runId"]);
    assert_eq!(again["duplicate"], false);
    setup.next_program().await;
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_refused_call_is_recorded_and_its_retry_is_tried_again(pool: PgPool) {
    let setup = setup(&pool).await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    let key = [("X-Request-Id", "req-9")];

    let (refused, _) = setup
        .call_with(&created.token, &key, Some("text/plain"), "hello")
        .await;

    assert_eq!(refused, StatusCode::FORBIDDEN);
    let records = setup.records().await;
    // A refused call keeps its hash and size, never its body.
    assert_eq!(records, vec![("not_approved".to_owned(), None, None)]);
    let (sha, size, content_type): (Vec<u8>, i32, String) = sqlx::query_as(
        "SELECT body_sha256, size_bytes, content_type FROM worker_webhook_deliveries
         WHERE worker_id = $1",
    )
    .bind(setup.worker)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        sha,
        <sha2::Sha256 as sha2::Digest>::digest(b"hello").to_vec()
    );
    assert_eq!(size, 5);
    assert_eq!(content_type, "text/plain");

    // Once approved, the sender's retry with the same key runs.
    setup.approve("alice").await;
    let (retried, body) = setup
        .call_with(&created.token, &key, Some("text/plain"), "hello")
        .await;
    assert_eq!(retried, StatusCode::ACCEPTED);
    assert_eq!(body["duplicate"], false);
    setup.next_program().await;
    let status = setup
        .hooks
        .status(setup.worker, user("alice"))
        .await
        .unwrap();
    let outcomes: Vec<_> = status
        .recent
        .iter()
        .map(|record| record.outcome.as_ref())
        .collect();
    assert_eq!(outcomes.len(), 2);
    assert_eq!(outcomes[1], "not_approved");
    assert_ne!(outcomes[0], "not_approved");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn the_sweep_drops_records_after_seven_days(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    let old = setup
        .accept_and_run(&created.token, r#"{"old":true}"#, None)
        .await;
    setup.next_program().await;
    sqlx::query(
        "UPDATE worker_webhook_deliveries SET received_at = now() - interval '8 days'
         WHERE id = $1",
    )
    .bind(old)
    .execute(&pool)
    .await
    .unwrap();
    let recent = setup
        .accept_and_run(&created.token, r#"{"new":true}"#, None)
        .await;
    setup.next_program().await;

    let purged = setup.hooks.sweep().await.unwrap();

    assert_eq!(purged, 1);
    let left: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM worker_webhook_deliveries WHERE worker_id = $1")
            .bind(setup.worker)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(left, vec![recent]);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_flood_past_the_cap_answers_429_and_writes_nothing(pool: PgPool) {
    let setup = setup_with(&pool, Some(3)).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    let bodies: Vec<String> = (0..10)
        .map(|call| format!(r#"{{"flood":{call}}}"#))
        .collect();

    let answers =
        futures::future::join_all(bodies.iter().map(|body| setup.json(&created.token, body))).await;

    let taken = answers
        .iter()
        .filter(|(status, _)| *status == StatusCode::ACCEPTED)
        .count();
    let limited = answers
        .iter()
        .filter(|(status, _)| *status == StatusCode::TOO_MANY_REQUESTS)
        .count();
    assert_eq!((taken, limited), (3, 7));
    assert_eq!(setup.records().await.len(), 3);
    // Refusals count against the same cap: a paused flood records at most 3.
    PgWorkerRepo::new(pool.clone())
        .set_paused(TEAM_A, true, &user("alice"))
        .await
        .unwrap();
    sqlx::query(
        "UPDATE worker_webhooks SET window_started_at = now() - interval '61 seconds'
         WHERE worker_id = $1",
    )
    .bind(setup.worker)
    .execute(&pool)
    .await
    .unwrap();
    let answers =
        futures::future::join_all(bodies.iter().map(|body| setup.json(&created.token, body))).await;
    assert_eq!(
        answers
            .iter()
            .filter(|(status, _)| *status == StatusCode::FORBIDDEN)
            .count(),
        3
    );
    assert_eq!(setup.records().await.len(), 6);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_rotated_address_gets_a_new_display_id_drawn_apart_from_its_token(pool: PgPool) {
    let setup = setup(&pool).await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    let rotated = setup
        .hooks
        .rotate(setup.worker, user("alice"))
        .await
        .unwrap();

    assert_ne!(rotated.webhook.display_id, created.webhook.display_id);
    for (display_id, token) in [
        (&created.webhook.display_id, &created.token),
        (&rotated.webhook.display_id, &rotated.token),
    ] {
        assert_eq!(display_id.len(), 8);
        assert!(
            !token.contains(display_id.as_str()),
            "{display_id} is in its token"
        );
    }
}

/// Make team A run as many workers as it can, so the next run is busy.
async fn fill_team(setup: &Setup) {
    for _ in 0..2 {
        sqlx::query(
            "INSERT INTO worker_runs (id, worker_id, version, team_id, run_as, trigger, profile,
                                      status)
             VALUES ($1, $2, 1, $3, 'macro|alice@test.com', 'manual', 'interactive', 'running')",
        )
        .bind(Uuid::now_v7())
        .bind(setup.worker)
        .bind(TEAM_A)
        .execute(&setup.pool)
        .await
        .unwrap();
    }
}

async fn free_team(setup: &Setup) {
    sqlx::query("DELETE FROM worker_runs WHERE worker_id = $1 AND status = 'running'")
        .bind(setup.worker)
        .execute(&setup.pool)
        .await
        .unwrap();
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_run_that_cannot_start_waits_then_lets_the_senders_retry_run(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    fill_team(&setup).await;

    let first = setup
        .hooks
        .accept(&created.token, incoming(r#"{"loan":1}"#, Some("loan-1")))
        .await
        .unwrap();
    let leased = setup.hooks.take(first.delivery_id).await.unwrap().unwrap();
    setup.hooks.run(leased).await.unwrap();

    // Busy: back in the queue with its body, backing off; a retry is still
    // the same call and answers the same run.
    let (outcome, body, deferrals, holds) = setup.delivery(first.delivery_id).await;
    assert_eq!(outcome, "queued");
    assert!(body.is_some());
    assert_eq!(deferrals, 1);
    assert!(holds);
    assert!(setup.hooks.take(first.delivery_id).await.unwrap().is_none());
    let retry = setup
        .hooks
        .accept(&created.token, incoming(r#"{"loan":1}"#, Some("loan-1")))
        .await
        .unwrap();
    assert!(retry.duplicate);
    assert_eq!(retry.run_id, first.run_id);

    // Still busy past the deferral window: it gives up and lets its key go.
    sqlx::query(
        "UPDATE worker_webhook_deliveries
         SET received_at = now() - interval '61 minutes', next_attempt_at = now()
         WHERE id = $1",
    )
    .bind(first.delivery_id)
    .execute(&pool)
    .await
    .unwrap();
    let leased = setup.hooks.take(first.delivery_id).await.unwrap().unwrap();
    setup.hooks.run(leased).await.unwrap();
    let (outcome, body, _, holds) = setup.delivery(first.delivery_id).await;
    assert_eq!(outcome, "not_started");
    assert!(body.is_none());
    assert!(!holds);
    assert!(setup.nothing_started());

    // The sender's retry is a new call, and runs once there is room.
    free_team(&setup).await;
    let again = setup
        .hooks
        .accept(&created.token, incoming(r#"{"loan":1}"#, Some("loan-1")))
        .await
        .unwrap();
    assert!(!again.duplicate);
    assert_ne!(again.run_id, first.run_id);
    let leased = setup.hooks.take(again.delivery_id).await.unwrap().unwrap();
    setup.hooks.run(leased).await.unwrap();
    assert_eq!(setup.next_program().await.run_id, again.run_id);
    assert_eq!(setup.delivery(again.delivery_id).await.0, "accepted");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_run_queued_before_a_restart_still_runs(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    // Accepted, then the host stopped before starting the run.
    let accepted = setup
        .hooks
        .accept(&created.token, incoming(r#"{"loan":2}"#, None))
        .await
        .unwrap();

    // Another host's pump finds it.
    let due = setup.hooks.due().await.unwrap();
    assert_eq!(due.len(), 1);
    setup
        .hooks
        .run(due.into_iter().next().unwrap())
        .await
        .unwrap();

    let program = setup.next_program().await;
    assert_eq!(program.run_id, accepted.run_id);
    assert_eq!(program.input["rawBody"], r#"{"loan":2}"#);
    // Once the run read it, the body and headers are gone.
    let (outcome, body, _, _) = setup.delivery(accepted.delivery_id).await;
    assert_eq!(outcome, "accepted");
    assert!(body.is_none());
    let headers: Option<Value> =
        sqlx::query_scalar("SELECT input_headers FROM worker_webhook_deliveries WHERE id = $1")
            .bind(accepted.delivery_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(headers.is_none());
    assert!(setup.hooks.due().await.unwrap().is_empty());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_run_a_stopped_host_took_is_taken_over_and_never_started_twice(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    let before_start = setup
        .hooks
        .accept(&created.token, incoming(r#"{"loan":3}"#, None))
        .await
        .unwrap();
    let mid_run = setup
        .hooks
        .accept(&created.token, incoming(r#"{"loan":4}"#, None))
        .await
        .unwrap();
    // A host took both, started one run, and stopped.
    setup
        .hooks
        .take(before_start.delivery_id)
        .await
        .unwrap()
        .unwrap();
    setup
        .hooks
        .take(mid_run.delivery_id)
        .await
        .unwrap()
        .unwrap();
    sqlx::query(
        "INSERT INTO worker_runs (id, worker_id, version, team_id, run_as, trigger, profile,
                                  status)
         VALUES ($1, $2, 1, $3, 'macro|alice@test.com', 'webhook', 'long', 'running')",
    )
    .bind(mid_run.run_id)
    .bind(setup.worker)
    .bind(TEAM_A)
    .execute(&pool)
    .await
    .unwrap();
    // Nothing is taken over while its host still holds it.
    assert!(setup.hooks.due().await.unwrap().is_empty());

    sqlx::query(
        "UPDATE worker_webhook_deliveries SET lease_until = now() - interval '1 second'
         WHERE worker_id = $1",
    )
    .bind(setup.worker)
    .execute(&pool)
    .await
    .unwrap();
    for leased in setup.hooks.due().await.unwrap() {
        setup.hooks.run(leased).await.unwrap();
    }

    assert_eq!(setup.next_program().await.run_id, before_start.run_id);
    assert!(setup.nothing_started());
    assert_eq!(setup.delivery(before_start.delivery_id).await.0, "accepted");
    assert_eq!(setup.delivery(mid_run.delivery_id).await.0, "accepted");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_queued_call_never_runs_once_its_address_or_approval_is_gone(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    let take = |body: &'static str| {
        let token = created.token.clone();
        let hooks = setup.hooks.clone();
        async move {
            hooks
                .accept(&token, incoming(body, Some(body)))
                .await
                .unwrap()
        }
    };
    // Queued, then the address was replaced: nothing runs.
    let rotated = take(r#"{"q":1}"#).await;
    let new = setup
        .hooks
        .rotate(setup.worker, user("alice"))
        .await
        .unwrap();
    for leased in setup.hooks.due().await.unwrap() {
        setup.hooks.run(leased).await.unwrap();
    }
    // Queued, then the team paused: nothing runs.
    let paused = setup
        .hooks
        .accept(&new.token, incoming(r#"{"q":2}"#, Some("q2")))
        .await
        .unwrap();
    PgWorkerRepo::new(pool.clone())
        .set_paused(TEAM_A, true, &user("alice"))
        .await
        .unwrap();
    for leased in setup.hooks.due().await.unwrap() {
        setup.hooks.run(leased).await.unwrap();
    }
    PgWorkerRepo::new(pool.clone())
        .set_paused(TEAM_A, false, &user("alice"))
        .await
        .unwrap();
    // Queued, then approval withdrawn by a new version: nothing runs.
    let unapproved = setup
        .hooks
        .accept(&new.token, incoming(r#"{"q":3}"#, Some("q3")))
        .await
        .unwrap();
    sqlx::query("UPDATE worker_consents SET approved_version = NULL WHERE worker_id = $1")
        .bind(setup.worker)
        .execute(&pool)
        .await
        .unwrap();
    for leased in setup.hooks.due().await.unwrap() {
        setup.hooks.run(leased).await.unwrap();
    }
    // Queued, then turned off: nothing runs.
    setup.approve("alice").await;
    let revoked = setup
        .hooks
        .accept(&new.token, incoming(r#"{"q":4}"#, Some("q4")))
        .await
        .unwrap();
    setup
        .hooks
        .disable(setup.worker, user("alice"))
        .await
        .unwrap();
    for leased in setup.hooks.due().await.unwrap() {
        setup.hooks.run(leased).await.unwrap();
    }

    assert!(setup.nothing_started());
    assert_eq!(setup.run_rows().await, 0);
    for call in [rotated, paused, unapproved, revoked] {
        let (outcome, body, _, holds) = setup.delivery(call.delivery_id).await;
        assert_eq!(outcome, "withdrawn");
        assert!(body.is_none());
        assert!(holds, "a withdrawn call keeps its key");
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_stored_body_is_sealed_and_opens_only_for_its_run(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    let body = r#"{"borrower":"BODY-SECRET-1"}"#;

    let accepted = setup
        .hooks
        .accept(&created.token, incoming(body, Some("seal-1")))
        .await
        .unwrap();

    let (sealed, raw, headers): (Option<Vec<u8>>, Option<String>, Option<Value>) = sqlx::query_as(
        "SELECT sealed_payload, raw_body, input_headers FROM worker_webhook_deliveries
             WHERE id = $1",
    )
    .bind(accepted.delivery_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let sealed = sealed.expect("the body is kept sealed until the run");
    assert!(
        raw.is_none() && headers.is_none(),
        "nothing is kept in the clear"
    );
    let text = String::from_utf8_lossy(&sealed);
    assert!(!text.contains("BODY-SECRET-1") && !text.contains("feedface"));

    // The run gets the right body back, and then it is gone.
    let leased = setup
        .hooks
        .take(accepted.delivery_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(leased.raw_body.as_deref(), Some(body));
    setup.hooks.run(leased).await.unwrap();
    let program = setup.next_program().await;
    assert_eq!(program.input["rawBody"], body);
    assert!(setup.delivery(accepted.delivery_id).await.1.is_none());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_sealed_body_moved_to_another_team_never_opens(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    let accepted = setup
        .hooks
        .accept(&created.token, incoming(r#"{"loan":9}"#, Some("seal-2")))
        .await
        .unwrap();
    // Bound to team A and this webhook: read as another team's, it fails.
    sqlx::query("UPDATE worker_webhook_deliveries SET team_id = $2 WHERE id = $1")
        .bind(accepted.delivery_id)
        .bind(Uuid::from_u128(0xb000_0000_0000_0000_0000_0000_0000_000b))
        .execute(&pool)
        .await
        .unwrap();

    let leased = setup
        .hooks
        .take(accepted.delivery_id)
        .await
        .unwrap()
        .unwrap();
    assert!(leased.raw_body.is_none() && leased.headers.is_none());
    assert!(leased.payload_unreadable);
    setup.hooks.run(leased).await.unwrap();
    assert!(setup.nothing_started(), "an unopened body starts no run");
    // It is tried again until the deferral window ends, never opened.
    let (outcome, sealed, _, _) = setup.delivery(accepted.delivery_id).await;
    assert_eq!(outcome, "queued");
    assert!(sealed.is_some());
}

/// A sealer whose opening fails while `down` is set, as a key service
/// outage does.
struct FlakySealer {
    inner: Arc<dyn custom_connections::domain::ports::SecretSealer>,
    down: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl custom_connections::domain::ports::SecretSealer for FlakySealer {
    async fn seal(&self, context: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, rootcause::Report> {
        self.inner.seal(context, plaintext).await
    }
    async fn open(&self, context: &[u8], sealed: &[u8]) -> Result<Vec<u8>, rootcause::Report> {
        if self.down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(rootcause::report!("key service unavailable").into_dynamic());
        }
        self.inner.open(context, sealed).await
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_body_that_cannot_be_opened_now_is_kept_and_tried_again(pool: PgPool) {
    let flaky = Arc::new(FlakySealer {
        inner: sealer(),
        down: std::sync::atomic::AtomicBool::new(false),
    });
    let setup = setup_sealed(&pool, None, flaky.clone()).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    let body = r#"{"loan":"L-7"}"#;
    let accepted = setup
        .hooks
        .accept(&created.token, incoming(body, Some("flaky-1")))
        .await
        .unwrap();

    flaky.down.store(true, std::sync::atomic::Ordering::SeqCst);
    let leased = setup
        .hooks
        .take(accepted.delivery_id)
        .await
        .unwrap()
        .unwrap();
    setup.hooks.run(leased).await.unwrap();
    assert!(setup.nothing_started());
    let (outcome, sealed, deferrals, claims_key) = setup.delivery(accepted.delivery_id).await;
    assert_eq!(outcome, "queued");
    assert!(sealed.is_some(), "the accepted body is kept");
    assert_eq!(deferrals, 1);
    assert!(claims_key);

    // Once the key service is back, the call runs with its body.
    flaky.down.store(false, std::sync::atomic::Ordering::SeqCst);
    sqlx::query("UPDATE worker_webhook_deliveries SET next_attempt_at = now() WHERE id = $1")
        .bind(accepted.delivery_id)
        .execute(&pool)
        .await
        .unwrap();
    let leased = setup
        .hooks
        .take(accepted.delivery_id)
        .await
        .unwrap()
        .unwrap();
    setup.hooks.run(leased).await.unwrap();
    assert_eq!(setup.next_program().await.input["rawBody"], body);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_requeue_after_the_lease_ran_out_changes_nothing(pool: PgPool) {
    use crate::domain::webhook::ports::WorkerWebhookRepo;
    let setup = setup(&pool).await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    let accepted = setup
        .hooks
        .accept(&created.token, incoming(r#"{"loan":1}"#, Some("lease-1")))
        .await
        .unwrap();
    let repo = PgWebhookRepo::new(pool.clone(), sealer());
    let leased = repo.lease(Some(accepted.delivery_id), 1).await.unwrap();
    assert_eq!(leased.len(), 1);
    // The lease ran out and another host took the call.
    sqlx::query(
        "UPDATE worker_webhook_deliveries SET lease_until = now() - interval '1 second' WHERE id = $1",
    )
    .bind(accepted.delivery_id)
    .execute(&pool)
    .await
    .unwrap();
    repo.requeue(accepted.delivery_id).await.unwrap();
    let (outcome, _, deferrals, _) = setup.delivery(accepted.delivery_id).await;
    assert_eq!(outcome, "starting");
    assert_eq!(deferrals, 0);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn without_its_key_the_webhook_takes_no_calls(pool: PgPool) {
    let setup = setup_sealed(
        &pool,
        None,
        Arc::new(custom_connections::domain::ports::NoSealer),
    )
    .await;
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();

    let (status, _) = setup.json(&created.token, r#"{"loan":3}"#).await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        setup.records().await.is_empty(),
        "nothing is stored or claimed"
    );
    assert!(setup.nothing_started());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn an_unknown_token_is_refused_before_the_body_is_read(pool: PgPool) {
    let setup = setup(&pool).await;
    let unknown = crate::domain::webhook::token::generate();
    // Over the cap and undeclared: read first, it would be refused as too
    // large; looked up first, it is simply unknown.
    let large = "x".repeat(300 * 1024);
    let (status, _) = setup.call(&unknown, Some("text/plain"), &large).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(setup.nothing_started());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_project_built_workers_webhook_is_managed_as_usual_and_stops_with_its_project(
    pool: PgPool,
) {
    let setup = setup(&pool).await;
    // The worker is built from a code project: its code changes only
    // through the project, but its webhook is still its owner's to manage.
    let project = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO code_projects
             (id, team_id, kind, name, artifacts_namespace, artifacts_repo, created_by)
         VALUES ($1, $2, 'worker', 'Hooked', 'test', 'p-hooked', 'macro|alice@test.com')",
    )
    .bind(project)
    .bind(TEAM_A)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE worker_entities SET project_id = $2 WHERE id = $1")
        .bind(setup.worker)
        .bind(project)
        .execute(&pool)
        .await
        .unwrap();
    setup.approve("alice").await;
    let created = setup
        .hooks
        .enable(setup.worker, user("alice"))
        .await
        .unwrap();
    let rotated = setup
        .hooks
        .rotate(setup.worker, user("alice"))
        .await
        .unwrap();
    assert_ne!(created.token, rotated.token);

    // Deleting the project stops webhook runs too.
    sqlx::query("UPDATE code_projects SET deleted_at = now() WHERE id = $1")
        .bind(project)
        .execute(&pool)
        .await
        .unwrap();
    let run = setup
        .runs
        .run(
            setup.worker,
            RunAs::WebhookOwner {
                owner: user("alice"),
                webhook_id: Uuid::now_v7(),
            },
            StartRun {
                program: crate::domain::run::models::RunProgram::default(),
                input: json!({"rawBody": "{}"}),
                trigger: RunTrigger::Webhook,
                depth: 0,
                version: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(run.status, RunStatus::Refused);
    assert!(
        run.error
            .unwrap()
            .contains("was deleted, so it no longer runs")
    );
    assert!(setup.nothing_started());
    setup
        .hooks
        .disable(setup.worker, user("alice"))
        .await
        .unwrap();
}
