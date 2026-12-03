//! The run path on a migrated database: real access checks, the real
//! worker and run repositories and real run tokens, with a scripted
//! sandbox, meter and data port. Alice owns team A, Bob is a member, Sam is
//! a support seat on team A, and Carol is on team B.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use entity_access::domain::service::EntityAccessServiceImpl;
use entity_access::outbound::PgAccessRepository;
use futures::future::BoxFuture;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::user_id::MacroUserIdStr;
use rootcause::Report;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use workspace_apps::domain::models::{
    AddAppRow, AppDataError, AppRows, DeclaredDatabase, OpenableDatabase, ReadAppRows, RowWrite,
    UpsertAppRow,
};
use workspace_apps::domain::ports::AppData;

use super::*;

mod crm;
mod project;
use crate::domain::models::{
    CreateWorker, UpdateWorker, WorkerError, WorkerManifest, WorkerSharing,
};
use crate::domain::ports::{WorkerRepo, WorkerService};
use crate::domain::run::models::{
    MeterRefusal, MeterRequest, MeterVerdict, ProgramRun, RunAs, RunStatus, RunTrigger, StartRun,
};
use crate::domain::run::ports::{
    KeyLock, Program, ProgramRunner, RefuseEveryRun, RunTokens, WorkerRunMeter, WorkerRunRepo,
    WorkerRunService,
};
use crate::domain::run::service::WorkerRunServiceImpl;
use crate::domain::service::WorkerServiceImpl;
use crate::outbound::pg_worker_repo::PgWorkerRepo;
use crate::outbound::run_tokens::ProcessRunTokens;

const TEAM_A: Uuid = Uuid::from_u128(0xa000_0000_0000_0000_0000_0000_0000_000a);
const INTAKE_DB: Uuid = Uuid::from_u128(0x0dbd_0000_0000_0000_0000_0000_0000_0001);
const INTAKE_TABLE: Uuid = Uuid::from_u128(0x0dbd_0000_0000_0000_0000_0000_0000_0002);
const OTHER_DB: Uuid = Uuid::from_u128(0x0dbd_0000_0000_0000_0000_0000_0000_0009);

fn user(name: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from(format!("macro|{name}@test.com")).unwrap()
}

/// Reads in flight at once, the most seen, and how many to hold for.
#[derive(Default)]
struct Gauge {
    now: AtomicUsize,
    most: AtomicUsize,
    /// When set, a read waits (up to a moment) until this many are in
    /// flight together, so a missing in-flight cap shows deterministically.
    hold: AtomicUsize,
}

/// Everyone can open the intake database; reads echo who asked. Rows added
/// with a text cell starting `key:` are kept, so upserts can find them; the
/// lookup waits before answering, which widens the window two concurrent
/// upserts would race in without the key lock.
#[derive(Clone, Default)]
struct OpensIntake {
    reads: Arc<Gauge>,
    keyed: Arc<Mutex<Vec<(String, Uuid)>>>,
    /// The routine each row write ran under and the agent it was made as,
    /// in order.
    writers: Arc<Mutex<Vec<(Option<Uuid>, Option<bot_id::BotId>)>>>,
}

/// The `key:` text of a row write's cells, if any.
fn key_text(cells: &[models_databases::CellWrite]) -> Option<String> {
    cells.iter().find_map(|cell| match &cell.value {
        models_databases::CellValue::Text(text) if text.starts_with("key:") => Some(text.clone()),
        _ => None,
    })
}

impl AppData for OpensIntake {
    async fn openable_databases(
        &self,
        _user: &MacroUserIdStr<'static>,
    ) -> Result<Vec<OpenableDatabase>, Report> {
        Ok(vec![
            OpenableDatabase {
                id: INTAKE_DB,
                name: "Client intake".to_owned(),
                table_ids: vec![INTAKE_TABLE],
            },
            // Shared to everyone, but owned on team B.
            OpenableDatabase {
                id: OTHER_DB,
                name: "Team B ledger".to_owned(),
                table_ids: vec![INTAKE_TABLE],
            },
        ])
    }

    async fn read_rows(
        &self,
        user: &MacroUserIdStr<'static>,
        _database: Uuid,
        tables: &[Uuid],
        _sql: &str,
    ) -> Result<AppRows, AppDataError> {
        let gauge = &self.reads;
        let now = gauge.now.fetch_add(1, Ordering::SeqCst) + 1;
        gauge.most.fetch_max(now, Ordering::SeqCst);
        let hold = gauge.hold.load(Ordering::SeqCst);
        let started = std::time::Instant::now();
        while gauge.now.load(Ordering::SeqCst) < hold
            && started.elapsed() < std::time::Duration::from_millis(300)
        {
            tokio::task::yield_now().await;
        }
        gauge.now.fetch_sub(1, Ordering::SeqCst);
        Ok(AppRows {
            column_info: Vec::new(),
            columns: tables.iter().map(Uuid::to_string).collect(),
            row_ids: vec![user.as_ref().to_owned()],
            rows: Vec::new(),
            raw_rows: Vec::new(),
        })
    }

    async fn write_row(
        &self,
        _user: &MacroUserIdStr<'static>,
        acting_bot: Option<bot_id::BotId>,
        _database: Uuid,
        write: RowWrite,
    ) -> Result<Option<Uuid>, AppDataError> {
        self.writers
            .lock()
            .unwrap()
            .push((agent_correlation::context::current_routine(), acting_bot));
        Ok(match write {
            RowWrite::Add { table_id, cells } => match key_text(&cells) {
                Some(key) => {
                    let row = Uuid::now_v7();
                    self.keyed.lock().unwrap().push((key, row));
                    Some(row)
                }
                None => Some(table_id),
            },
            RowWrite::Update { .. } => None,
        })
    }

    async fn rows_with_key(
        &self,
        _user: &MacroUserIdStr<'static>,
        _database: Uuid,
        _table: Uuid,
        _column: Uuid,
        key: &models_databases::CellValue,
    ) -> Result<Vec<Uuid>, AppDataError> {
        let models_databases::CellValue::Text(key) = key else {
            return Ok(Vec::new());
        };
        let found = self
            .keyed
            .lock()
            .unwrap()
            .iter()
            .filter(|(stored, _)| stored == key)
            .map(|(_, row)| *row)
            .collect();
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        Ok(found)
    }
}

/// A meter answering one verdict and recording every call.
struct Meter {
    verdict: MeterVerdict,
    admitted: Mutex<Vec<MeterRequest>>,
    finished: Mutex<Vec<(Option<Uuid>, bool)>>,
}

impl Meter {
    fn answering(verdict: MeterVerdict) -> Arc<Self> {
        Arc::new(Self {
            verdict,
            admitted: Mutex::default(),
            finished: Mutex::default(),
        })
    }
}

#[async_trait]
impl WorkerRunMeter for Meter {
    async fn admit(&self, request: &MeterRequest) -> Result<MeterVerdict, Report> {
        self.admitted.lock().unwrap().push(request.clone());
        Ok(self.verdict.clone())
    }

    async fn finish(
        &self,
        _caller: &MacroUserIdStr<'static>,
        charge: Option<Uuid>,
        ran: bool,
    ) -> Result<(), Report> {
        self.finished.lock().unwrap().push((charge, ran));
        Ok(())
    }
}

type Service = WorkerRunServiceImpl<
    PgWorkerRepo,
    PgRunRepo,
    EntityAccessServiceImpl<PgAccessRepository>,
    OpensIntake,
>;
type Script = Box<dyn Fn(Arc<Service>, Program) -> BoxFuture<'static, ProgramRun> + Send + Sync>;

/// A sandbox that runs a script with the service in hand, so a "program"
/// can call the worker routes with its real run token.
struct Sandbox {
    service: OnceLock<std::sync::Weak<Service>>,
    script: Script,
    programs: Mutex<Vec<Program>>,
}

#[async_trait]
impl ProgramRunner for Sandbox {
    async fn run(&self, program: Program, _cancel: CancellationToken) -> ProgramRun {
        self.programs.lock().unwrap().push(program.clone());
        let service = self
            .service
            .get()
            .and_then(std::sync::Weak::upgrade)
            .unwrap();
        (self.script)(service, program).await
    }
}

fn succeeded(value: Value) -> ProgramRun {
    ProgramRun {
        started: true,
        status: RunStatus::Succeeded,
        result: Some(value),
        error: None,
        logs: String::new(),
    }
}

struct Setup {
    workers:
        WorkerServiceImpl<PgWorkerRepo, EntityAccessServiceImpl<PgAccessRepository>, OpensIntake>,
    runs: Arc<Service>,
    sandbox: Arc<Sandbox>,
    repo: PgWorkerRepo,
    tokens: Arc<ProcessRunTokens>,
    reads: Arc<Gauge>,
    data: OpensIntake,
}

fn setup(pool: &PgPool, meter: Arc<dyn WorkerRunMeter>, script: Script) -> Setup {
    setup_connected(
        pool,
        meter,
        script,
        Arc::new(crate::domain::run::ports::NoConnections),
    )
}

fn setup_connected(
    pool: &PgPool,
    meter: Arc<dyn WorkerRunMeter>,
    script: Script,
    connections: Arc<dyn crate::domain::run::ports::WorkerConnections>,
) -> Setup {
    let access = Arc::new(EntityAccessServiceImpl::new(PgAccessRepository::new(
        pool.clone(),
    )));
    let sandbox = Arc::new(Sandbox {
        service: OnceLock::new(),
        script,
        programs: Mutex::default(),
    });
    let tokens = Arc::new(ProcessRunTokens::new());
    let reads = Arc::new(Gauge::default());
    let data = OpensIntake {
        reads: reads.clone(),
        keyed: Arc::default(),
        writers: Arc::default(),
    };
    let runs = Arc::new(
        WorkerRunServiceImpl::new(
            PgWorkerRepo::new(pool.clone()),
            PgRunRepo::new(pool.clone()),
            access.clone(),
            data.clone(),
            meter,
            tokens.clone(),
            sandbox.clone(),
        )
        .with_connections(connections),
    );
    sandbox.service.set(Arc::downgrade(&runs)).ok();
    Setup {
        workers: WorkerServiceImpl::new(PgWorkerRepo::new(pool.clone()), access, data.clone()),
        runs,
        sandbox,
        repo: PgWorkerRepo::new(pool.clone()),
        tokens,
        reads,
        data,
    }
}

fn returns_input() -> Script {
    Box::new(|_, program| Box::pin(async move { succeeded(program.input) }))
}

fn reads_intake() -> WorkerManifest {
    WorkerManifest {
        reads: vec![DeclaredDatabase {
            database_id: INTAKE_DB,
            table_ids: vec![INTAKE_TABLE],
            name: String::new(),
        }],
        writes: vec![DeclaredDatabase {
            database_id: INTAKE_DB,
            table_ids: vec![INTAKE_TABLE],
            name: String::new(),
        }],
        ..WorkerManifest::default()
    }
}

/// Alice's team worker.
async fn team_worker(setup: &Setup) -> Uuid {
    setup
        .workers
        .create(
            user("alice"),
            CreateWorker {
                name: "Intake sorter".to_owned(),
                source: "export async function main({input}) { return input; }".to_owned(),
                manifest: reads_intake(),
                sharing: Some(WorkerSharing::Team),
                note: None,
            },
        )
        .await
        .unwrap()
        .id
}

fn manual(input: Value) -> StartRun {
    StartRun {
        program: crate::domain::run::models::RunProgram::default(),
        input,
        trigger: RunTrigger::Manual,
        depth: 0,
        version: None,
    }
}

fn scheduled() -> StartRun {
    StartRun {
        program: crate::domain::run::models::RunProgram::default(),
        input: json!({"tick": 1}),
        trigger: RunTrigger::Schedule,
        depth: 0,
        version: None,
    }
}

fn routine(owner: &str) -> RunAs {
    RunAs::RoutineOwner {
        owner: user(owner),
        routine_id: Uuid::now_v7(),
        firing: format!("schedule:{}", Uuid::now_v7()),
    }
}

fn charged() -> MeterVerdict {
    MeterVerdict::Run {
        charge: Some(Uuid::now_v7()),
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn the_author_runs_it_and_the_meter_settles(pool: PgPool) {
    let meter = Meter::answering(charged());
    let setup = setup(&pool, meter.clone(), returns_input());
    let worker = team_worker(&setup).await;

    let run = setup
        .runs
        .run(
            worker,
            RunAs::Caller(user("alice")),
            manual(json!({"n": 1})),
        )
        .await
        .unwrap();

    assert_eq!(run.status, RunStatus::Succeeded);
    assert_eq!(run.result, Some(json!({"n": 1})));
    assert_eq!(run.run_as, "macro|alice@test.com");
    let admitted = meter.admitted.lock().unwrap().clone();
    assert_eq!(admitted.len(), 1);
    assert!(!admitted[0].unattended);
    assert_eq!(admitted[0].team_id, Some(TEAM_A));
    assert_eq!(meter.finished.lock().unwrap()[0].1, true);
    let metered: bool =
        sqlx::query_scalar("SELECT metered_at IS NOT NULL FROM worker_runs WHERE id = $1")
            .bind(run.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(metered);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_teammate_runs_as_themselves_only_after_allowing_it(pool: PgPool) {
    let meter = Meter::answering(charged());
    let setup = setup(&pool, meter.clone(), returns_input());
    let worker = team_worker(&setup).await;

    let refused = setup
        .runs
        .run(worker, RunAs::Caller(user("bob")), manual(json!(null)))
        .await;
    assert!(matches!(refused, Err(WorkerError::Undeclared(_))));
    assert!(meter.admitted.lock().unwrap().is_empty());

    setup
        .repo
        .set_consent(
            worker,
            &user("bob"),
            &crate::domain::models::WorkerConsent {
                rights: reads_intake().rights(),
                approved_version: None,
            },
        )
        .await
        .unwrap();
    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("bob")), manual(json!(null)))
        .await
        .unwrap();
    assert_eq!(run.status, RunStatus::Succeeded);
    assert_eq!(run.run_as, "macro|bob@test.com");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn another_team_never_reaches_the_meter(pool: PgPool) {
    let meter = Meter::answering(charged());
    let setup = setup(&pool, meter.clone(), returns_input());
    let worker = team_worker(&setup).await;

    let refused = setup
        .runs
        .run(worker, RunAs::Caller(user("carol")), manual(json!(null)))
        .await;
    assert!(matches!(refused, Err(WorkerError::NotFound)));
    assert!(meter.admitted.lock().unwrap().is_empty());
    assert!(setup.sandbox.programs.lock().unwrap().is_empty());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_routine_runs_only_a_version_its_owner_approved(pool: PgPool) {
    let meter = Meter::answering(charged());
    let setup = setup(&pool, meter.clone(), returns_input());
    let worker = team_worker(&setup).await;

    // Writing a version (as the AI does for its person) never approves it.
    let unapproved = setup
        .runs
        .run(worker, routine("alice"), scheduled())
        .await
        .unwrap();
    assert_eq!(unapproved.status, RunStatus::Refused);

    let approve = |version| crate::domain::models::WorkerConsent {
        rights: reads_intake().rights(),
        approved_version: Some(version),
    };
    setup
        .repo
        .set_consent(worker, &user("alice"), &approve(1))
        .await
        .unwrap();
    let approved = setup
        .runs
        .run(worker, routine("alice"), scheduled())
        .await
        .unwrap();
    assert_eq!(approved.status, RunStatus::Succeeded);
    assert_eq!(
        approved.profile,
        crate::domain::run::models::RunProfile::Long
    );

    // A new version leaves the routine waiting for a new approval.
    let receipt = entity_access::domain::models::EntityAccessReceipt::<
        entity_access::domain::models::EditAccessLevel,
    >::try_new_authenticated_user(
        user("alice"),
        entity_access::domain::models::Entity {
            entity_id: worker.to_string(),
            entity_type: model_entity::EntityType::Worker,
        },
        entity_access::domain::models::EntityPermission::AccessLevel {
            access_level: entity_access::domain::models::AccessLevel::Owner,
        },
    )
    .unwrap();
    setup
        .workers
        .update(
            receipt,
            UpdateWorker {
                source: Some("export async function main() { return 2; }".to_owned()),
                ..UpdateWorker::default()
            },
        )
        .await
        .unwrap();
    let after_edit = setup
        .runs
        .run(worker, routine("alice"), scheduled())
        .await
        .unwrap();
    assert_eq!(after_edit.status, RunStatus::Refused);
    assert_eq!(setup.sandbox.programs.lock().unwrap().len(), 1);
}

/// A new version of the worker, written as Alice (as the AI does for her),
/// with the same manifest.
async fn edit_code(setup: &Setup, worker: Uuid) {
    let receipt = entity_access::domain::models::EntityAccessReceipt::<
        entity_access::domain::models::EditAccessLevel,
    >::try_new_authenticated_user(
        user("alice"),
        entity_access::domain::models::Entity {
            entity_id: worker.to_string(),
            entity_type: model_entity::EntityType::Worker,
        },
        entity_access::domain::models::EntityPermission::AccessLevel {
            access_level: entity_access::domain::models::AccessLevel::Owner,
        },
    )
    .unwrap();
    setup
        .workers
        .update(
            receipt,
            UpdateWorker {
                source: Some("export async function main() { return 2; }".to_owned()),
                ..UpdateWorker::default()
            },
        )
        .await
        .unwrap();
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn without_a_signed_in_session_only_the_approved_version_runs(pool: PgPool) {
    let meter = Meter::answering(charged());
    let setup = setup(&pool, meter.clone(), returns_input());
    let worker = team_worker(&setup).await;
    let away = |name| RunAs::UnattendedCaller(user(name));

    // Writing a version (as the AI does for its person) never approves it.
    let author = setup
        .runs
        .run(worker, away("alice"), manual(json!(null)))
        .await;
    assert!(matches!(author, Err(WorkerError::Undeclared(_))));

    // Allowing the manifest is enough in Bob's own session, not without it.
    let allow = |approved_version| crate::domain::models::WorkerConsent {
        rights: reads_intake().rights(),
        approved_version,
    };
    setup
        .repo
        .set_consent(worker, &user("bob"), &allow(None))
        .await
        .unwrap();
    let allowed_only = setup
        .runs
        .run(worker, away("bob"), manual(json!(null)))
        .await;
    assert!(matches!(allowed_only, Err(WorkerError::Undeclared(_))));
    assert!(meter.admitted.lock().unwrap().is_empty());

    setup
        .repo
        .set_consent(worker, &user("bob"), &allow(Some(1)))
        .await
        .unwrap();
    let approved = setup
        .runs
        .run(worker, away("bob"), manual(json!(null)))
        .await
        .unwrap();
    assert_eq!(approved.status, RunStatus::Succeeded);
    assert_eq!(approved.run_as, "macro|bob@test.com");

    // A support seat never runs without its person, approved or not.
    setup
        .repo
        .set_consent(worker, &user("sam"), &allow(Some(1)))
        .await
        .unwrap();
    let seat = setup
        .runs
        .run(worker, away("sam"), manual(json!(null)))
        .await;
    assert!(matches!(seat, Err(WorkerError::SupportSeat)));

    // New code under the same manifest: Bob's allowance still covers his
    // own signed-in runs, but nothing else runs it until he approves it.
    edit_code(&setup, worker).await;
    let after_edit = setup
        .runs
        .run(worker, away("bob"), manual(json!(null)))
        .await;
    assert!(matches!(after_edit, Err(WorkerError::Undeclared(_))));
    let attended = setup
        .runs
        .run(worker, RunAs::Caller(user("bob")), manual(json!(null)))
        .await
        .unwrap();
    assert_eq!(attended.status, RunStatus::Succeeded);
    assert_eq!(attended.version, 2);
    assert_eq!(setup.sandbox.programs.lock().unwrap().len(), 2);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_run_has_at_most_its_cap_of_workspace_calls_in_flight(pool: PgPool) {
    const CALLS: usize = 12;
    let script: Script = Box::new(|service, program| {
        Box::pin(async move {
            let calls = (0..CALLS).map(|_| {
                service.read_rows(
                    &program.token,
                    program.run_id,
                    ReadAppRows {
                        database_id: INTAKE_DB,
                        sql: "SELECT 1".to_owned(),
                    },
                )
            });
            let answered = futures::future::join_all(calls)
                .await
                .into_iter()
                .filter(Result::is_ok)
                .count();
            succeeded(json!({ "answered": answered }))
        })
    });
    let setup = setup(&pool, Meter::answering(charged()), script);
    setup.reads.hold.store(CALLS, Ordering::SeqCst);
    let worker = team_worker(&setup).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();

    // Every call is answered; the ones past the cap waited their turn.
    assert_eq!(run.status, RunStatus::Succeeded);
    assert_eq!(run.result, Some(json!({ "answered": CALLS })));
    assert_eq!(
        setup.reads.most.load(Ordering::SeqCst),
        crate::domain::run::models::MAX_CALLS_IN_FLIGHT
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_support_seat_test_runs_as_itself_but_never_unattended(pool: PgPool) {
    let meter = Meter::answering(charged());
    let setup = setup(&pool, meter.clone(), returns_input());
    let worker = team_worker(&setup).await;
    setup
        .repo
        .set_consent(
            worker,
            &user("sam"),
            &crate::domain::models::WorkerConsent {
                rights: reads_intake().rights(),
                approved_version: Some(1),
            },
        )
        .await
        .unwrap();

    let attended = setup
        .runs
        .run(worker, RunAs::Caller(user("sam")), manual(json!(null)))
        .await
        .unwrap();
    assert_eq!(attended.status, RunStatus::Succeeded);
    assert_eq!(attended.run_as, "macro|sam@test.com");

    let unattended = setup
        .runs
        .run(worker, routine("sam"), scheduled())
        .await
        .unwrap();
    assert_eq!(unattended.status, RunStatus::Refused);
    assert_eq!(meter.admitted.lock().unwrap().len(), 1);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn no_credit_skips_unattended_runs_and_refuses_attended_ones(pool: PgPool) {
    let meter = Meter::answering(MeterVerdict::Refused(MeterRefusal::NoCredit));
    let setup = setup(&pool, meter.clone(), returns_input());
    let worker = team_worker(&setup).await;
    setup
        .repo
        .set_consent(
            worker,
            &user("alice"),
            &crate::domain::models::WorkerConsent {
                rights: reads_intake().rights(),
                approved_version: Some(1),
            },
        )
        .await
        .unwrap();

    let attended = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();
    let unattended = setup
        .runs
        .run(worker, routine("alice"), scheduled())
        .await
        .unwrap();

    assert_eq!(attended.status, RunStatus::Refused);
    assert_eq!(unattended.status, RunStatus::Skipped);
    assert!(setup.sandbox.programs.lock().unwrap().is_empty());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_host_without_a_meter_runs_nothing(pool: PgPool) {
    let setup = setup(&pool, Arc::new(RefuseEveryRun), returns_input());
    let worker = team_worker(&setup).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();

    assert_eq!(run.status, RunStatus::Refused);
    assert!(setup.sandbox.programs.lock().unwrap().is_empty());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_run_started_by_another_runs_writes_goes_no_deeper(pool: PgPool) {
    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    let worker = team_worker(&setup).await;

    let run = setup
        .runs
        .run(
            worker,
            RunAs::Caller(user("alice")),
            StartRun {
                program: crate::domain::run::models::RunProgram::default(),
                input: json!(null),
                trigger: RunTrigger::Manual,
                depth: 2,
                version: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(run.status, RunStatus::Refused);
}

/// A program that tries its own declared table, an undeclared database,
/// and another run's id, then reports what happened.
fn probes_the_routes() -> Script {
    Box::new(|service, program| {
        Box::pin(async move {
            let declared = service
                .read_rows(
                    &program.token,
                    program.run_id,
                    ReadAppRows {
                        database_id: INTAKE_DB,
                        sql: "SELECT * FROM t".to_owned(),
                    },
                )
                .await
                .map(|rows| rows.row_ids);
            let undeclared = service
                .add_row(
                    &program.token,
                    program.run_id,
                    AddAppRow {
                        database_id: OTHER_DB,
                        table_id: INTAKE_TABLE,
                        cells: vec![
                            serde_json::from_value(json!({
                                "column": Uuid::now_v7(),
                                "value": {"type": "text", "value": "x"},
                            }))
                            .unwrap(),
                        ],
                    },
                )
                .await;
            let other_run = service
                .read_rows(
                    &program.token,
                    Uuid::now_v7(),
                    ReadAppRows {
                        database_id: INTAKE_DB,
                        sql: "SELECT 1".to_owned(),
                    },
                )
                .await;
            succeeded(json!({
                "declared": declared.ok(),
                "undeclared": matches!(undeclared, Err(WorkerError::Undeclared(_))),
                "otherRun": matches!(other_run, Err(WorkerError::Forbidden)),
                "token": program.token,
            }))
        })
    })
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn route_calls_are_held_to_their_run_and_manifest(pool: PgPool) {
    let setup = setup(&pool, Meter::answering(charged()), probes_the_routes());
    let worker = team_worker(&setup).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();
    let result = run.result.unwrap();

    assert_eq!(result["declared"], json!(["macro|alice@test.com"]));
    assert_eq!(result["undeclared"], json!(true));
    assert_eq!(result["otherRun"], json!(true));
    // Once the run ended, its token reaches nothing.
    let after = setup
        .runs
        .read_rows(
            result["token"].as_str().unwrap(),
            run.id,
            ReadAppRows {
                database_id: INTAKE_DB,
                sql: "SELECT 1".to_owned(),
            },
        )
        .await;
    assert!(matches!(after, Err(WorkerError::Forbidden)));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn pausing_the_team_cuts_a_running_worker_off(pool: PgPool) {
    let switch = PgWorkerRepo::new(pool.clone());
    let pausing: Script = Box::new(move |service, program| {
        let switch = switch.clone();
        Box::pin(async move {
            switch
                .set_paused(TEAM_A, true, &user("alice"))
                .await
                .unwrap();
            let call = service
                .read_rows(
                    &program.token,
                    program.run_id,
                    ReadAppRows {
                        database_id: INTAKE_DB,
                        sql: "SELECT 1".to_owned(),
                    },
                )
                .await;
            succeeded(json!({"paused": matches!(call, Err(WorkerError::Paused))}))
        })
    });
    let setup = setup(&pool, Meter::answering(charged()), pausing);
    let worker = team_worker(&setup).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();
    assert_eq!(run.result.unwrap()["paused"], json!(true));

    let next = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();
    assert_eq!(next.status, RunStatus::Refused);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_team_runs_at_most_two_workers_at_once(pool: PgPool) {
    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    let worker = team_worker(&setup).await;
    let repo = PgRunRepo::new(pool.clone());
    let new_run = |id| NewRun {
        id,
        worker_id: worker,
        version: 1,
        team_id: Some(TEAM_A),
        run_as: user("alice"),
        trigger: RunTrigger::Manual,
        routine_id: None,
        routine_firing: None,
        depth: 0,
        input: json!(null),
        truncated: false,
    };
    for _ in 0..2 {
        assert_eq!(
            repo.admit(&new_run(Uuid::now_v7()), RunProfile::Interactive)
                .await
                .unwrap(),
            Admission::Admitted
        );
    }
    assert!(matches!(
        repo.admit(&new_run(Uuid::now_v7()), RunProfile::Interactive)
            .await
            .unwrap(),
        Admission::Busy(_)
    ));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn one_runs_token_never_reaches_another_running_run(pool: PgPool) {
    let runs = PgRunRepo::new(pool.clone());
    let script: Script = Box::new(move |service, program| {
        let runs = runs.clone();
        Box::pin(async move {
            // Another run of the same worker, by the same person, running now.
            let other = NewRun {
                id: Uuid::now_v7(),
                worker_id: service
                    .get_run(program.run_id, user("alice"))
                    .await
                    .unwrap()
                    .worker_id,
                version: 1,
                team_id: Some(TEAM_A),
                run_as: user("alice"),
                trigger: RunTrigger::Manual,
                routine_id: None,
                routine_firing: None,
                depth: 0,
                input: json!(null),
                truncated: false,
            };
            runs.admit(&other, RunProfile::Interactive).await.unwrap();
            let call = service
                .read_rows(
                    &program.token,
                    other.id,
                    ReadAppRows {
                        database_id: INTAKE_DB,
                        sql: "SELECT 1".to_owned(),
                    },
                )
                .await;
            succeeded(json!({"refused": matches!(call, Err(WorkerError::Forbidden))}))
        })
    });
    let setup = setup(&pool, Meter::answering(charged()), script);
    let worker = team_worker(&setup).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();
    assert_eq!(run.result.unwrap()["refused"], json!(true));
}

/// A token signed with the right key but naming another team (or person)
/// for a real running run is refused: every claim must match the run.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_token_whose_claims_differ_from_its_run_is_refused(pool: PgPool) {
    let minted: Arc<OnceLock<Arc<ProcessRunTokens>>> = Arc::new(OnceLock::new());
    let keys = minted.clone();
    let script: Script = Box::new(move |service, program| {
        let keys = keys.clone();
        Box::pin(async move {
            let tokens = keys.get().unwrap();
            let run = service
                .get_run(program.run_id, user("alice"))
                .await
                .unwrap();
            let honest = crate::domain::run::models::RunClaims {
                run_id: run.id,
                worker_id: run.worker_id,
                version: run.version,
                team_id: run.team_id,
                user: run.run_as.clone(),
                unattended: false,
                program: crate::domain::run::models::RunProgram::default(),
            };
            let forged = |claims: crate::domain::run::models::RunClaims| {
                tokens
                    .mint(&claims, std::time::Duration::from_secs(60))
                    .unwrap()
            };
            let other_team = forged(crate::domain::run::models::RunClaims {
                team_id: Some(Uuid::now_v7()),
                ..honest.clone()
            });
            let other_person = forged(crate::domain::run::models::RunClaims {
                user: "macro|bob@test.com".to_owned(),
                ..honest.clone()
            });
            let read = |token: String| {
                let service = service.clone();
                async move {
                    service
                        .read_rows(
                            &token,
                            program.run_id,
                            ReadAppRows {
                                database_id: INTAKE_DB,
                                sql: "SELECT 1".to_owned(),
                            },
                        )
                        .await
                }
            };
            succeeded(json!({
                "otherTeam": matches!(read(other_team).await, Err(WorkerError::Forbidden)),
                "otherPerson": matches!(read(other_person).await, Err(WorkerError::Forbidden)),
            }))
        })
    });
    let setup = setup(&pool, Meter::answering(charged()), script);
    minted.set(setup.tokens.clone()).ok();
    let worker = team_worker(&setup).await;

    let result = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap()
        .result
        .unwrap();
    assert_eq!(result["otherTeam"], json!(true));
    assert_eq!(result["otherPerson"], json!(true));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_worker_belongs_to_a_team_and_reaches_only_its_databases(pool: PgPool) {
    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    let create = |who: &str, database| {
        setup.workers.create(
            user(who),
            CreateWorker {
                name: "Ledger reader".to_owned(),
                source: "export async function main() { return 1; }".to_owned(),
                manifest: WorkerManifest {
                    reads: vec![DeclaredDatabase {
                        database_id: database,
                        table_ids: vec![INTAKE_TABLE],
                        name: String::new(),
                    }],
                    ..WorkerManifest::default()
                },
                sharing: None,
                note: None,
            },
        )
    };
    // Someone on no team cannot have a worker no team could stop.
    assert!(matches!(
        create("dana", INTAKE_DB).await,
        Err(WorkerError::NoTeam)
    ));
    // A database shared from another team is refused at save.
    assert!(matches!(
        create("alice", OTHER_DB).await,
        Err(WorkerError::Invalid(_))
    ));
    assert!(create("alice", INTAKE_DB).await.is_ok());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_declared_database_that_leaves_the_team_is_refused_on_the_next_call(pool: PgPool) {
    let db = pool.clone();
    let script: Script = Box::new(move |service, program| {
        let db = db.clone();
        Box::pin(async move {
            sqlx::query(
                "UPDATE database_entities SET user_id = 'macro|carol@test.com' WHERE database_id = $1",
            )
            .bind(INTAKE_DB)
            .execute(&db)
            .await
            .unwrap();
            let call = service
                .read_rows(
                    &program.token,
                    program.run_id,
                    ReadAppRows {
                        database_id: INTAKE_DB,
                        sql: "SELECT 1".to_owned(),
                    },
                )
                .await;
            succeeded(json!({"refused": matches!(call, Err(WorkerError::Undeclared(_)))}))
        })
    });
    let setup = setup(&pool, Meter::answering(charged()), script);
    let worker = team_worker(&setup).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();
    assert_eq!(run.result.unwrap()["refused"], json!(true));
}

/// A server restart can hand the same routine firing out again: the worker
/// runs once, and the repeat is refused without running.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_routine_firing_runs_its_worker_once(pool: PgPool) {
    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    let worker = team_worker(&setup).await;
    setup
        .repo
        .set_consent(
            worker,
            &user("alice"),
            &crate::domain::models::WorkerConsent {
                rights: reads_intake().rights(),
                approved_version: Some(1),
            },
        )
        .await
        .unwrap();
    let firing = RunAs::RoutineOwner {
        owner: user("alice"),
        routine_id: Uuid::now_v7(),
        firing: "schedule:2026-11-14T09:00:00Z".to_owned(),
    };

    let first = setup
        .runs
        .run(worker, firing.clone(), scheduled())
        .await
        .unwrap();
    let again = setup.runs.run(worker, firing, scheduled()).await;

    assert_eq!(first.status, RunStatus::Succeeded);
    assert!(matches!(again, Err(WorkerError::Refused(_))), "{again:?}");
    assert_eq!(setup.sandbox.programs.lock().unwrap().len(), 1);
}

/// Two worker routines running on a team: a third firing is busy, keeps
/// its firing free, and runs once after a slot frees.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_busy_firing_is_not_used_up_and_runs_once_later(pool: PgPool) {
    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    let worker = team_worker(&setup).await;
    setup
        .repo
        .set_consent(
            worker,
            &user("alice"),
            &crate::domain::models::WorkerConsent {
                rights: reads_intake().rights(),
                approved_version: Some(1),
            },
        )
        .await
        .unwrap();
    let repo = PgRunRepo::new(pool.clone());
    let mut holding = Vec::new();
    for _ in 0..2 {
        let id = Uuid::now_v7();
        holding.push(id);
        repo.admit(
            &NewRun {
                id,
                worker_id: worker,
                version: 1,
                team_id: Some(TEAM_A),
                run_as: user("alice"),
                trigger: RunTrigger::Event,
                routine_id: None,
                routine_firing: None,
                depth: 0,
                input: json!(null),
                truncated: false,
            },
            RunProfile::Long,
        )
        .await
        .unwrap();
    }
    let firing = RunAs::RoutineOwner {
        owner: user("alice"),
        routine_id: Uuid::now_v7(),
        firing: "event:01a1d6e8-0000-7000-8000-000000000001".to_owned(),
    };
    let event = || StartRun {
        program: crate::domain::run::models::RunProgram::default(),
        input: json!({"trigger": "event"}),
        trigger: RunTrigger::Event,
        depth: 0,
        version: None,
    };

    let busy = setup
        .runs
        .run(worker, firing.clone(), event())
        .await
        .unwrap();
    assert_eq!(busy.status, RunStatus::Busy);
    assert!(setup.sandbox.programs.lock().unwrap().is_empty());

    for id in holding {
        repo.finish(
            id,
            &crate::domain::run::models::Finished {
                status: RunStatus::Succeeded,
                result: None,
                error: None,
                logs: None,
                truncated: false,
                started: true,
                duration_ms: 1,
            },
        )
        .await
        .unwrap();
    }
    let ran = setup
        .runs
        .run(worker, firing.clone(), event())
        .await
        .unwrap();
    let again = setup.runs.run(worker, firing, event()).await;

    assert_eq!(ran.status, RunStatus::Succeeded);
    assert!(matches!(again, Err(WorkerError::Refused(_))), "{again:?}");
    assert_eq!(setup.sandbox.programs.lock().unwrap().len(), 1);
}

/// Busy refusals never count toward the hourly limits: a hundred of them
/// still leave the next run admitted once a slot frees.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn busy_refusals_do_not_use_up_the_hourly_limits(pool: PgPool) {
    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    let worker = team_worker(&setup).await;
    let repo = PgRunRepo::new(pool.clone());
    let new_run = || NewRun {
        id: Uuid::now_v7(),
        worker_id: worker,
        version: 1,
        team_id: Some(TEAM_A),
        run_as: user("alice"),
        trigger: RunTrigger::Event,
        routine_id: None,
        routine_firing: None,
        depth: 0,
        input: json!(null),
        truncated: false,
    };
    let holding: Vec<NewRun> = (0..2).map(|_| new_run()).collect();
    for run in &holding {
        assert_eq!(
            repo.admit(run, RunProfile::Long).await.unwrap(),
            Admission::Admitted
        );
    }
    for _ in 0..100 {
        assert!(matches!(
            repo.admit(&new_run(), RunProfile::Long).await.unwrap(),
            Admission::Busy(_)
        ));
    }
    repo.finish(
        holding[0].id,
        &crate::domain::run::models::Finished {
            status: RunStatus::Succeeded,
            result: None,
            error: None,
            logs: None,
            truncated: false,
            started: true,
            duration_ms: 1,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        repo.admit(&new_run(), RunProfile::Long).await.unwrap(),
        Admission::Admitted
    );
}

/// A meter that cannot answer leaves an event firing busy and free; it runs
/// once when the meter answers again.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn an_unavailable_meter_leaves_the_firing_free(pool: PgPool) {
    let down = setup(
        &pool,
        Meter::answering(MeterVerdict::Refused(MeterRefusal::Unavailable)),
        returns_input(),
    );
    let worker = team_worker(&down).await;
    down.repo
        .set_consent(
            worker,
            &user("alice"),
            &crate::domain::models::WorkerConsent {
                rights: reads_intake().rights(),
                approved_version: Some(1),
            },
        )
        .await
        .unwrap();
    let firing = RunAs::RoutineOwner {
        owner: user("alice"),
        routine_id: Uuid::now_v7(),
        firing: "event:01a1d6e8-0000-7000-8000-000000000002".to_owned(),
    };
    let event = || StartRun {
        program: crate::domain::run::models::RunProgram::default(),
        input: json!({"trigger": "event"}),
        trigger: RunTrigger::Event,
        depth: 0,
        version: None,
    };

    let busy = down
        .runs
        .run(worker, firing.clone(), event())
        .await
        .unwrap();
    assert_eq!(busy.status, RunStatus::Busy);
    let firing_kept: Option<String> =
        sqlx::query_scalar("SELECT routine_firing FROM worker_runs WHERE id = $1")
            .bind(busy.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(firing_kept, None);
    assert!(down.sandbox.programs.lock().unwrap().is_empty());

    let up = setup(&pool, Meter::answering(charged()), returns_input());
    let ran = up.runs.run(worker, firing.clone(), event()).await.unwrap();
    let again = up.runs.run(worker, firing, event()).await;
    assert_eq!(ran.status, RunStatus::Succeeded);
    assert!(matches!(again, Err(WorkerError::Refused(_))), "{again:?}");
    assert_eq!(up.sandbox.programs.lock().unwrap().len(), 1);
}

/// A caller that checked one version never runs another: an edit landing
/// in between is refused as stale, before the meter.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_checked_version_runs_only_while_current(pool: PgPool) {
    let meter = Meter::answering(charged());
    let setup = setup(&pool, meter.clone(), returns_input());
    let worker = team_worker(&setup).await;
    let checked = |version| StartRun {
        program: crate::domain::run::models::RunProgram::default(),
        input: json!(null),
        trigger: RunTrigger::Manual,
        depth: 0,
        version: Some(version),
    };

    let ran = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), checked(1))
        .await
        .unwrap();
    assert_eq!(ran.status, RunStatus::Succeeded);

    let receipt = entity_access::domain::models::EntityAccessReceipt::<
        entity_access::domain::models::EditAccessLevel,
    >::try_new_authenticated_user(
        user("alice"),
        entity_access::domain::models::Entity {
            entity_id: worker.to_string(),
            entity_type: model_entity::EntityType::Worker,
        },
        entity_access::domain::models::EntityPermission::AccessLevel {
            access_level: entity_access::domain::models::AccessLevel::Owner,
        },
    )
    .unwrap();
    setup
        .workers
        .update(
            receipt,
            UpdateWorker {
                source: Some("export async function main() { return 2; }".to_owned()),
                ..UpdateWorker::default()
            },
        )
        .await
        .unwrap();

    let stale = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), checked(1))
        .await;
    assert!(
        matches!(
            stale,
            Err(WorkerError::Stale {
                base: 1,
                current: 2
            })
        ),
        "{stale:?}"
    );
    assert_eq!(meter.admitted.lock().unwrap().len(), 1);
    assert_eq!(setup.sandbox.programs.lock().unwrap().len(), 1);
}

// Connected-app calls (Workers phase 2).

use crate::domain::models::DeclaredConnection;
use crate::domain::run::models::{
    ConnectionAnswer, ConnectionCall, ConnectionFailure, ConnectionGate, ConnectionSlot,
    NewConnectionCall, WORKER_CONNECTION_CALLS_PER_DAY, WORKER_CONNECTION_WRITES_PER_DAY,
};
use crate::domain::run::ports::WorkerConnections;

/// Connected apps that record every step and answer what they are set to.
#[derive(Default)]
struct Apps {
    /// The do-not-contact refusal, when set.
    send_refusal: Option<String>,
    /// The meter's answer; `None` runs with charge `charge-1`.
    gate: Option<ConnectionGate>,
    checked: Mutex<Vec<String>>,
    admitted: Mutex<Vec<(String, String, bool)>>,
    executed: Mutex<Vec<(String, String, String)>>,
    finished: Mutex<Vec<(String, bool)>>,
    /// The unsubscribe link's answer: a URL, or the refusal text; unset,
    /// a link to `LINK`.
    link: Option<Result<String, String>>,
    /// Make no link at all (a host without them).
    no_link: bool,
    /// What reading an Outlook message answers; unset, it fails.
    original: Option<Value>,
    /// The production do-not-contact gate, when set, in place of
    /// `send_refusal`.
    real_gate: Option<Arc<dyn ::crm::domain::dnd::OutsideSendGate>>,
    /// Each link asked for: team and recipient.
    linked: Mutex<Vec<(Uuid, String)>>,
}

#[async_trait]
impl WorkerConnections for Apps {
    async fn read_only(&self, _app: &str, action: &str) -> Option<bool> {
        action.contains("FETCH").then_some(true)
    }

    async fn check_send(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        arguments: &Value,
    ) -> Result<(), String> {
        self.checked.lock().unwrap().push(tool.to_owned());
        if let Some(gate) = &self.real_gate {
            return gate.check_reaching_call(user, tool, arguments).await;
        }
        match &self.send_refusal {
            Some(refusal) => Err(refusal.clone()),
            None => Ok(()),
        }
    }

    async fn admit(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        unattended: bool,
    ) -> Result<ConnectionGate, Report> {
        self.admitted
            .lock()
            .unwrap()
            .push((user.as_ref().to_owned(), tool.to_owned(), unattended));
        Ok(self.gate.clone().unwrap_or(ConnectionGate::Run {
            charge: Some("charge-1".to_owned()),
        }))
    }

    async fn finish(&self, _user: &MacroUserIdStr<'static>, charge: String, succeeded: bool) {
        self.finished.lock().unwrap().push((charge, succeeded));
    }

    async fn execute(
        &self,
        user: &MacroUserIdStr<'static>,
        app: &str,
        action: &str,
        arguments: &Value,
    ) -> Result<ConnectionAnswer, ConnectionFailure> {
        self.executed.lock().unwrap().push((
            user.as_ref().to_owned(),
            app.to_owned(),
            action.to_owned(),
        ));
        if action == crate::domain::run::unsubscribe::OUTLOOK_GET_MESSAGE {
            return match &self.original {
                Some(message) => Ok(ConnectionAnswer {
                    successful: true,
                    data: message.clone(),
                    error: None,
                }),
                None => Err(ConnectionFailure::Provider("not found".to_owned())),
            };
        }
        Ok(ConnectionAnswer {
            successful: true,
            data: json!({"app": app, "action": action, "arguments": arguments}),
            error: None,
        })
    }

    async fn unsubscribe_link(
        &self,
        team: Uuid,
        recipient: &str,
    ) -> Result<Option<::crm::domain::dnd::unsubscribe::UnsubscribeLink>, String> {
        self.linked
            .lock()
            .unwrap()
            .push((team, recipient.to_owned()));
        if self.no_link {
            return Ok(None);
        }
        match &self.link {
            None => Ok(Some(::crm::domain::dnd::unsubscribe::UnsubscribeLink {
                url: LINK.to_owned(),
            })),
            Some(Ok(url)) => Ok(Some(::crm::domain::dnd::unsubscribe::UnsubscribeLink {
                url: url.clone(),
            })),
            Some(Err(text)) => Err(text.clone()),
        }
    }
}

/// The link the fake connections make unless told otherwise.
const LINK: &str = "https://api.example.test/unsubscribe/mun_default";

/// The intake manifest plus Gmail, reading mail and sending it.
fn connected() -> WorkerManifest {
    WorkerManifest {
        connections: vec![DeclaredConnection {
            app: "gmail".to_owned(),
            actions: vec![
                "GMAIL_SEND_EMAIL".to_owned(),
                "GMAIL_FETCH_EMAILS".to_owned(),
            ],
        }],
        ..reads_intake()
    }
}

/// Alice's team worker that calls Gmail.
async fn connected_worker(setup: &Setup) -> Uuid {
    setup
        .workers
        .create(
            user("alice"),
            CreateWorker {
                name: "Mail sorter".to_owned(),
                source: "export async function main() { return null; }".to_owned(),
                manifest: connected(),
                sharing: Some(WorkerSharing::Team),
                note: None,
            },
        )
        .await
        .unwrap()
        .id
}

/// A program making `calls` (app, action) in order and returning, for each,
/// the answer's data or the refusal.
fn calls(calls: Vec<(&'static str, &'static str)>) -> Script {
    Box::new(move |service, program| {
        let calls = calls.clone();
        Box::pin(async move {
            let mut answers = Vec::new();
            for (app, action) in calls {
                let answer = service
                    .call_connection(
                        &program.token,
                        program.run_id,
                        ConnectionCall {
                            app: app.to_owned(),
                            action: action.to_owned(),
                            arguments: json!({"to": "lead@example.test"}),
                        },
                    )
                    .await;
                answers.push(match answer {
                    Ok(answer) => answer.data,
                    Err(WorkerError::Undeclared(_)) => json!("undeclared"),
                    Err(WorkerError::Refused(text)) => json!({"refused": text}),
                    Err(other) => json!({"error": other.to_string()}),
                });
            }
            succeeded(json!(answers))
        })
    })
}

async fn recorded_calls(pool: &PgPool) -> Vec<(String, String, bool, String)> {
    sqlx::query_as(
        "SELECT run_as, action, read_only, outcome FROM worker_connection_calls ORDER BY created_at",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn the_owner_runs_declared_actions_on_their_own_connection(pool: PgPool) {
    let apps = Arc::new(Apps::default());
    let setup = setup_connected(
        &pool,
        Meter::answering(charged()),
        calls(vec![
            ("gmail", "GMAIL_FETCH_EMAILS"),
            ("gmail", "GMAIL_DELETE_DRAFT"),
            ("slack", "SLACK_SEND_MESSAGE"),
        ]),
        apps.clone(),
    );
    let worker = connected_worker(&setup).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();

    let answers = run.result.unwrap();
    assert_eq!(answers[0]["action"], json!("GMAIL_FETCH_EMAILS"));
    assert_eq!(answers[1], json!("undeclared"));
    assert_eq!(answers[2], json!("undeclared"));
    assert_eq!(
        *apps.executed.lock().unwrap(),
        vec![(
            "macro|alice@test.com".to_owned(),
            "gmail".to_owned(),
            "GMAIL_FETCH_EMAILS".to_owned()
        )]
    );
    assert_eq!(
        *apps.admitted.lock().unwrap(),
        vec![(
            "macro|alice@test.com".to_owned(),
            "gmail:GMAIL_FETCH_EMAILS".to_owned(),
            false
        )]
    );
    assert_eq!(
        *apps.finished.lock().unwrap(),
        vec![("charge-1".to_owned(), true)]
    );
    assert_eq!(
        recorded_calls(&pool).await,
        vec![(
            "macro|alice@test.com".to_owned(),
            "GMAIL_FETCH_EMAILS".to_owned(),
            true,
            "ok".to_owned()
        )]
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_teammates_run_never_reaches_a_connection(pool: PgPool) {
    let apps = Arc::new(Apps::default());
    let setup = setup_connected(
        &pool,
        Meter::answering(charged()),
        calls(vec![("gmail", "GMAIL_FETCH_EMAILS")]),
        apps.clone(),
    );
    let worker = connected_worker(&setup).await;
    setup
        .repo
        .set_consent(
            worker,
            &user("bob"),
            &crate::domain::models::WorkerConsent {
                rights: connected().rights(),
                approved_version: None,
            },
        )
        .await
        .unwrap();

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("bob")), manual(json!(null)))
        .await
        .unwrap();

    assert_eq!(run.status, RunStatus::Succeeded);
    assert!(run.result.unwrap()[0]["refused"].is_string());
    assert!(apps.executed.lock().unwrap().is_empty());
    assert!(apps.admitted.lock().unwrap().is_empty());
    assert!(recorded_calls(&pool).await.is_empty());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_send_to_someone_marked_do_not_contact_sends_nothing(pool: PgPool) {
    let apps = Arc::new(Apps {
        send_refusal: Some(
            "lead@example.test asked not to be emailed. Nothing was sent.".to_owned(),
        ),
        ..Apps::default()
    });
    let setup = setup_connected(
        &pool,
        Meter::answering(charged()),
        calls(vec![("gmail", "GMAIL_SEND_EMAIL")]),
        apps.clone(),
    );
    let worker = connected_worker(&setup).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();

    assert_eq!(
        run.result.unwrap()[0]["refused"],
        json!("lead@example.test asked not to be emailed. Nothing was sent.")
    );
    assert_eq!(
        *apps.checked.lock().unwrap(),
        vec!["gmail:GMAIL_SEND_EMAIL".to_owned()]
    );
    assert!(apps.admitted.lock().unwrap().is_empty());
    assert!(apps.executed.lock().unwrap().is_empty());
    assert!(recorded_calls(&pool).await.is_empty());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_meter_refusal_sends_nothing_and_is_on_record(pool: PgPool) {
    let apps = Arc::new(Apps {
        gate: Some(ConnectionGate::Refuse(
            "Nothing was sent. No credit.".to_owned(),
        )),
        ..Apps::default()
    });
    let setup = setup_connected(
        &pool,
        Meter::answering(charged()),
        calls(vec![("gmail", "GMAIL_SEND_EMAIL")]),
        apps.clone(),
    );
    let worker = connected_worker(&setup).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();

    assert_eq!(
        run.result.unwrap()[0]["refused"],
        json!("Nothing was sent. No credit.")
    );
    assert!(apps.executed.lock().unwrap().is_empty());
    assert!(apps.finished.lock().unwrap().is_empty());
    assert_eq!(
        recorded_calls(&pool).await,
        vec![(
            "macro|alice@test.com".to_owned(),
            "GMAIL_SEND_EMAIL".to_owned(),
            false,
            "refused".to_owned()
        )]
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_run_stops_at_its_connected_app_call_limit(pool: PgPool) {
    let limit = RunProfile::Interactive.max_connection_calls();
    let apps = Arc::new(Apps::default());
    let setup = setup_connected(
        &pool,
        Meter::answering(charged()),
        calls(vec![
            ("gmail", "GMAIL_FETCH_EMAILS");
            usize::try_from(limit).unwrap() + 1
        ]),
        apps.clone(),
    );
    let worker = connected_worker(&setup).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();

    let answers = run.result.unwrap();
    let answers = answers.as_array().unwrap();
    assert!(
        answers[..answers.len() - 1]
            .iter()
            .all(|answer| answer["app"] == json!("gmail"))
    );
    assert!(answers.last().unwrap()["refused"].is_string());
    assert_eq!(
        apps.executed.lock().unwrap().len(),
        usize::try_from(limit).unwrap()
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn concurrent_calls_never_pass_the_daily_limits(pool: PgPool) {
    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    let worker = connected_worker(&setup).await;
    let repo = PgRunRepo::new(pool.clone());
    let run_id = Uuid::now_v7();
    let admitted = repo
        .admit(
            &NewRun {
                id: run_id,
                worker_id: worker,
                version: 1,
                team_id: Some(TEAM_A),
                run_as: user("alice"),
                trigger: RunTrigger::Schedule,
                routine_id: None,
                routine_firing: None,
                depth: 0,
                input: json!(null),
                truncated: false,
            },
            RunProfile::Long,
        )
        .await
        .unwrap();
    assert_eq!(admitted, Admission::Admitted);
    let take = |read_only: bool| {
        let repo = repo.clone();
        async move {
            repo.take_connection_call(
                &NewConnectionCall {
                    run_id,
                    worker_id: worker,
                    run_as: "macro|alice@test.com".to_owned(),
                    app: "gmail".to_owned(),
                    action: "GMAIL_FETCH_EMAILS".to_owned(),
                    read_only,
                    send: false,
                },
                RunProfile::Long.max_connection_calls(),
            )
            .await
            .unwrap()
        }
    };
    let taken = |slots: Vec<ConnectionSlot>| {
        slots
            .into_iter()
            .filter(|slot| matches!(slot, ConnectionSlot::Taken(_)))
            .count()
    };

    // Three calls left today: ten at once take exactly three.
    sqlx::query(
        "INSERT INTO worker_connection_days (worker_id, day, calls, writes)
         VALUES ($1, (now() AT TIME ZONE 'UTC')::date, $2, 0)",
    )
    .bind(worker)
    .bind(WORKER_CONNECTION_CALLS_PER_DAY - 3)
    .execute(&pool)
    .await
    .unwrap();
    let slots = futures::future::join_all((0..10).map(|_| take(true))).await;
    assert_eq!(taken(slots.clone()), 3);
    assert!(slots.contains(&ConnectionSlot::DayLimit));

    // One write left: five writes at once take one, and reads still go.
    sqlx::query("UPDATE worker_connection_days SET calls = 0, writes = $2 WHERE worker_id = $1")
        .bind(worker)
        .bind(WORKER_CONNECTION_WRITES_PER_DAY - 1)
        .execute(&pool)
        .await
        .unwrap();
    let slots = futures::future::join_all((0..5).map(|_| take(false))).await;
    assert_eq!(taken(slots), 1);
    assert!(matches!(take(true).await, ConnectionSlot::Taken(_)));

    // Every taken call counts toward the run's own limit too.
    let counted: i32 = sqlx::query_scalar("SELECT connection_calls FROM worker_runs WHERE id = $1")
        .bind(run_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(counted, 5);

    // Sends have their own count, the owner's limit: with the writes used
    // up, sends still go, and past the send limit they stop while writes
    // are untouched.
    let send = || {
        let repo = repo.clone();
        async move {
            repo.take_connection_call(
                &NewConnectionCall {
                    run_id,
                    worker_id: worker,
                    run_as: "macro|alice@test.com".to_owned(),
                    app: "gmail".to_owned(),
                    action: "GMAIL_SEND_EMAIL".to_owned(),
                    read_only: false,
                    send: true,
                },
                RunProfile::Long.max_connection_calls(),
            )
            .await
            .unwrap()
        }
    };
    sqlx::query("UPDATE worker_connection_days SET writes = $2 WHERE worker_id = $1")
        .bind(worker)
        .bind(WORKER_CONNECTION_WRITES_PER_DAY)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(take(false).await, ConnectionSlot::DayLimit);
    sqlx::query("UPDATE worker_entities SET daily_send_limit = 3 WHERE id = $1")
        .bind(worker)
        .execute(&pool)
        .await
        .unwrap();
    let slots = futures::future::join_all((0..6).map(|_| send())).await;
    assert_eq!(taken(slots.clone()), 3);
    assert!(slots.contains(&ConnectionSlot::SendLimit));
    let (writes, sends): (i32, i32) =
        sqlx::query_as("SELECT writes, sends FROM worker_connection_days WHERE worker_id = $1")
            .bind(worker)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((writes, sends), (WORKER_CONNECTION_WRITES_PER_DAY, 3));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_worker_sends_one_hundred_a_day_until_its_owner_sets_a_limit(pool: PgPool) {
    use crate::domain::ports::WorkerRepo as _;
    use crate::domain::run::models::{WORKER_SENDS_PER_DAY_CEILING, WORKER_SENDS_PER_DAY_DEFAULT};

    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    let worker = connected_worker(&setup).await;
    assert_eq!(WORKER_SENDS_PER_DAY_DEFAULT, 100);
    assert_eq!(WORKER_SENDS_PER_DAY_CEILING, 500);
    assert_eq!(setup.repo.send_limit(worker).await.unwrap(), Some(100));
    assert!(setup.repo.set_send_limit(worker, 500).await.unwrap());
    assert_eq!(setup.repo.send_limit(worker).await.unwrap(), Some(500));
    // The table refuses anything outside 1 to 500, whatever writes it.
    for limit in [0, 501] {
        assert!(
            setup.repo.set_send_limit(worker, limit).await.is_err(),
            "{limit}"
        );
    }
    assert!(!setup.repo.set_send_limit(Uuid::now_v7(), 10).await.unwrap());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn an_approval_covers_the_connections_it_saw(pool: PgPool) {
    let apps = Arc::new(Apps::default());
    let setup = setup_connected(
        &pool,
        Meter::answering(charged()),
        calls(vec![("gmail", "GMAIL_FETCH_EMAILS")]),
        apps.clone(),
    );
    let worker = connected_worker(&setup).await;
    let approve = |rights: WorkerManifest| {
        let repo = setup.repo.clone();
        async move {
            repo.set_consent(
                worker,
                &user("alice"),
                &crate::domain::models::WorkerConsent {
                    rights,
                    approved_version: Some(1),
                },
            )
            .await
            .unwrap();
        }
    };

    // Approved without the connections: the routine does not run it.
    approve(reads_intake().rights()).await;
    let refused = setup
        .runs
        .run(worker, routine("alice"), scheduled())
        .await
        .unwrap();
    assert_eq!(refused.status, RunStatus::Refused);
    assert!(apps.executed.lock().unwrap().is_empty());

    approve(connected().rights()).await;
    let run = setup
        .runs
        .run(worker, routine("alice"), scheduled())
        .await
        .unwrap();
    assert_eq!(run.status, RunStatus::Succeeded);
    assert!(apps.admitted.lock().unwrap()[0].2);
    assert_eq!(apps.executed.lock().unwrap().len(), 1);
}

#[test]
fn manifest_rights_hold_connections_in_one_order() {
    let mut reordered = connected();
    reordered.connections[0].actions.reverse();
    reordered.connections.push(DeclaredConnection {
        app: "slack".to_owned(),
        actions: vec!["SLACK_LIST_CHANNELS".to_owned()],
    });
    let mut other = reordered.clone();
    other.connections.reverse();
    assert_eq!(reordered.rights(), other.rights());
    assert_ne!(reordered.rights(), connected().rights());
    assert!(connected().allows_connection("gmail", "GMAIL_SEND_EMAIL"));
    assert!(!connected().allows_connection("gmail", "gmail_send_email"));
    assert!(!connected().allows_connection("slack", "GMAIL_SEND_EMAIL"));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_manifest_names_apps_and_actions_in_the_providers_case(pool: PgPool) {
    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    for connection in [
        DeclaredConnection {
            app: "Gmail".to_owned(),
            actions: vec!["GMAIL_SEND_EMAIL".to_owned()],
        },
        DeclaredConnection {
            app: "gmail".to_owned(),
            actions: vec!["gmail_send_email".to_owned()],
        },
        DeclaredConnection {
            app: "gmail".to_owned(),
            actions: Vec::new(),
        },
    ] {
        let created = setup
            .workers
            .create(
                user("alice"),
                CreateWorker {
                    name: "Mail sorter".to_owned(),
                    source: "export async function main() { return null; }".to_owned(),
                    manifest: WorkerManifest {
                        connections: vec![connection],
                        ..WorkerManifest::default()
                    },
                    sharing: None,
                    note: None,
                },
            )
            .await;
        assert!(
            matches!(created, Err(WorkerError::Invalid(_))),
            "{created:?}"
        );
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_run_off_the_persons_session_meters_as_unattended(pool: PgPool) {
    let meter = Meter::answering(charged());
    let apps = Arc::new(Apps::default());
    let setup = setup_connected(
        &pool,
        meter.clone(),
        calls(vec![("gmail", "GMAIL_FETCH_EMAILS")]),
        apps.clone(),
    );
    let worker = connected_worker(&setup).await;
    setup
        .repo
        .set_consent(
            worker,
            &user("alice"),
            &crate::domain::models::WorkerConsent {
                rights: connected().rights(),
                approved_version: Some(1),
            },
        )
        .await
        .unwrap();

    // A manual run through an API token, an SDK token or an agent.
    let run = setup
        .runs
        .run(
            worker,
            RunAs::UnattendedCaller(user("alice")),
            manual(json!(null)),
        )
        .await
        .unwrap();

    assert_eq!(run.status, RunStatus::Succeeded);
    assert!(meter.admitted.lock().unwrap()[0].unattended);
    assert!(apps.admitted.lock().unwrap()[0].2);
}

#[test]
fn texting_calling_and_enrolling_are_held_and_their_lookalikes_are_not() {
    use crate::domain::models::held_worker_action;
    for held in [
        "HIGHLEVEL_ADD_CONTACT_TO_WORKFLOW",
        "HUBSPOT_ENROLL_CONTACT_IN_SEQUENCE",
        "MAILCHIMP_SEND_CAMPAIGN",
        "TWILIO_SEND_SMS",
        "WHATSAPP_SEND_MESSAGE",
        "AIRCALL_MAKE_CALL",
        "TELNYX_SEND_TEXT",
        "TELNYX_CREATE_TEXT_MESSAGE",
        "SLYBROADCAST_DROP_VOICEMAIL",
    ] {
        assert!(held_worker_action(held), "{held}");
    }
    for allowed in [
        "GMAIL_SEND_EMAIL",
        "GMAIL_FETCH_EMAILS",
        "TWILIO_LIST_CALLS",
        "GOOGLEDOCS_GET_DOCUMENT_TEXT",
        "HUBSPOT_CREATE_CONTACT",
    ] {
        assert!(!held_worker_action(allowed), "{allowed}");
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_manifest_holding_a_held_action_is_refused(pool: PgPool) {
    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    let created = setup
        .workers
        .create(
            user("alice"),
            CreateWorker {
                name: "Drip".to_owned(),
                source: "export async function main() { return null; }".to_owned(),
                manifest: WorkerManifest {
                    connections: vec![DeclaredConnection {
                        app: "highlevel_mcp".to_owned(),
                        actions: vec!["HIGHLEVEL_ADD_CONTACT_TO_WORKFLOW".to_owned()],
                    }],
                    ..WorkerManifest::default()
                },
                sharing: None,
                note: None,
            },
        )
        .await;
    assert!(
        matches!(&created, Err(WorkerError::Invalid(text)) if text.contains("held for now")),
        "{created:?}"
    );
}

const KEY_COLUMN: Uuid = Uuid::from_u128(0x0dbd_0000_0000_0000_0000_0000_0000_00c1);

fn upsert(key: &str) -> UpsertAppRow {
    UpsertAppRow {
        database_id: INTAKE_DB,
        table_id: INTAKE_TABLE,
        key_column_id: KEY_COLUMN,
        cells: vec![models_databases::CellWrite {
            column: models_databases::ColumnId::from_uuid(KEY_COLUMN),
            value: models_databases::CellValue::Text(key.to_owned()),
        }],
    }
}

/// A program that upserts the same key twice at once, then once more, and
/// tries the refusals.
fn upserts_one_key_concurrently() -> Script {
    Box::new(|service, program| {
        Box::pin(async move {
            let (first, second) = futures::join!(
                service.upsert_row(&program.token, program.run_id, upsert("key:L-100")),
                service.upsert_row(&program.token, program.run_id, upsert("key:L-100")),
            );
            let third = service
                .upsert_row(&program.token, program.run_id, upsert("key:L-100"))
                .await;
            let mut no_key = upsert("key:L-100");
            no_key.cells[0].column = models_databases::ColumnId::from_uuid(INTAKE_TABLE);
            let no_key = service
                .upsert_row(&program.token, program.run_id, no_key)
                .await;
            let mut undeclared = upsert("key:L-100");
            undeclared.table_id = KEY_COLUMN;
            let undeclared = service
                .upsert_row(&program.token, program.run_id, undeclared)
                .await;
            let (first, second, third) = (first.unwrap(), second.unwrap(), third.unwrap());
            succeeded(json!({
                "created": [first.created, second.created, third.created],
                "rows": [first.row_id, second.row_id, third.row_id],
                "noKey": matches!(no_key, Err(WorkerError::Invalid(_))),
                "undeclared": matches!(undeclared, Err(WorkerError::Undeclared(_))),
            }))
        })
    })
}

/// A program that adds a row and upserts one.
fn adds_and_upserts_a_row() -> Script {
    Box::new(|service, program| {
        Box::pin(async move {
            let added = service
                .add_row(
                    &program.token,
                    program.run_id,
                    AddAppRow {
                        database_id: INTAKE_DB,
                        table_id: INTAKE_TABLE,
                        cells: vec![
                            serde_json::from_value(json!({
                                "column": Uuid::now_v7(),
                                "value": {"type": "text", "value": "x"},
                            }))
                            .unwrap(),
                        ],
                    },
                )
                .await;
            let upserted = service
                .upsert_row(&program.token, program.run_id, upsert("key:L-200"))
                .await;
            succeeded(json!({
                "added": added.is_ok(),
                "upserted": upserted.is_ok(),
            }))
        })
    })
}

/// A routine's worker writes as its routine, so the databases events they
/// publish never start a routine; a person's run writes as nobody's.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_routines_worker_writes_rows_as_its_routine(pool: PgPool) {
    let setup = setup(&pool, Meter::answering(charged()), adds_and_upserts_a_row());
    let worker = team_worker(&setup).await;
    setup
        .repo
        .set_consent(
            worker,
            &user("alice"),
            &crate::domain::models::WorkerConsent {
                rights: reads_intake().rights(),
                approved_version: Some(1),
            },
        )
        .await
        .unwrap();
    let routine_id = Uuid::now_v7();
    let firing = RunAs::RoutineOwner {
        owner: user("alice"),
        routine_id,
        firing: format!("schedule:{}", Uuid::now_v7()),
    };

    let by_routine = setup.runs.run(worker, firing, scheduled()).await.unwrap();
    let by_person = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();

    let expected = json!({"added": true, "upserted": true});
    assert_eq!(by_routine.result, Some(expected.clone()));
    assert_eq!(by_person.result, Some(expected));
    assert_eq!(
        *setup.data.writers.lock().unwrap(),
        vec![
            (Some(routine_id), None),
            (Some(routine_id), None),
            (None, None),
            (None, None),
        ]
    );
}

/// A run an agent asked for writes its rows as that agent acting for the
/// person, so the databases events they publish start no row routine.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn an_agents_worker_run_writes_rows_as_the_agent(pool: PgPool) {
    let setup = setup(&pool, Meter::answering(charged()), adds_and_upserts_a_row());
    let worker = team_worker(&setup).await;
    let asked_by_agent = StartRun {
        program: crate::domain::run::models::RunProgram {
            agent: Some(bot_id::BotId::TEST_A),
            routine_id: None,
        },
        ..manual(json!(null))
    };

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), asked_by_agent)
        .await
        .unwrap();

    assert_eq!(run.result, Some(json!({"added": true, "upserted": true})));
    assert_eq!(
        *setup.data.writers.lock().unwrap(),
        vec![
            (None, Some(bot_id::BotId::TEST_A)),
            (None, Some(bot_id::BotId::TEST_A)),
        ]
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn concurrent_upserts_of_one_key_add_one_row(pool: PgPool) {
    let setup = setup(
        &pool,
        Meter::answering(charged()),
        upserts_one_key_concurrently(),
    );
    let worker = team_worker(&setup).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();

    assert_eq!(run.status, RunStatus::Succeeded, "{:?}", run.error);
    let result = run.result.unwrap();
    let created: Vec<bool> = serde_json::from_value(result["created"].clone()).unwrap();
    assert_eq!(created.iter().filter(|created| **created).count(), 1);
    assert!(!created[2]);
    let rows: Vec<Uuid> = serde_json::from_value(result["rows"].clone()).unwrap();
    assert!(rows.iter().all(|row| *row == rows[0]));
    assert_eq!(result["noKey"], json!(true));
    assert_eq!(result["undeclared"], json!(true));
    let keyed = setup.data.keyed.lock().unwrap().clone();
    assert_eq!(keyed.len(), 1, "one key, one row: {keyed:?}");
    // Each upsert counted as one call, refusals after the call check too.
    assert_eq!(run.api_calls, 4);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_key_lock_holds_until_released_or_dropped(pool: PgPool) {
    let repo = PgRunRepo::new(pool);
    let table = Uuid::now_v7();
    let held = repo.lock_key(table, "t:L-1").await.unwrap();
    let other_key = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        repo.lock_key(table, "t:L-2"),
    )
    .await;
    assert!(other_key.is_ok(), "another key is not held up");
    other_key.unwrap().unwrap().release().await;
    let waiting = tokio::time::timeout(
        std::time::Duration::from_millis(300),
        repo.lock_key(table, "t:L-1"),
    )
    .await;
    assert!(waiting.is_err(), "the same key waits while held");
    drop(held);
    let after_drop = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        repo.lock_key(table, "t:L-1"),
    )
    .await;
    assert!(after_drop.is_ok(), "a dropped lock lets the next holder in");
}

mod fetch {
    //! `worker.fetch` through the real fetch service, with an in-memory
    //! connection, a recording transport and a scripted outside-action
    //! meter: the meter is asked before anything is sent, and a refusal
    //! sends nothing.

    use std::collections::HashMap;
    use std::convert::Infallible;
    use std::time::Duration;

    use custom_connections::domain::fetch::{FetchServiceImpl, RepoConnectionTeams};
    use custom_connections::domain::models::{
        AuthKind, AuthSettings, CustomConnection, FetchMethod, FetchRequest, ReadPath,
        StoredConnection, VerifySignature, WriteOperation,
    };
    use custom_connections::domain::ports::{
        ConnectionRepo, HttpTransport, OutboundRequest, OutboundResponse, SecretSealer,
        TransportError,
    };
    use custom_connections::domain::service::seal_context;

    use super::*;
    use crate::domain::run::models::{OutsideCall, OutsideGate};
    use crate::domain::run::ports::WorkerOutsideMeter;

    #[derive(Clone, Default)]
    struct Connections(Arc<Mutex<HashMap<Uuid, StoredConnection>>>);

    impl ConnectionRepo for Connections {
        type Err = Infallible;
        async fn insert(&self, stored: &StoredConnection) -> Result<bool, Infallible> {
            self.0
                .lock()
                .unwrap()
                .insert(stored.connection.id, stored.clone());
            Ok(true)
        }
        async fn get(&self, id: Uuid) -> Result<Option<StoredConnection>, Infallible> {
            Ok(self.0.lock().unwrap().get(&id).cloned())
        }
        async fn list(&self, _team: Uuid) -> Result<Vec<StoredConnection>, Infallible> {
            Ok(Vec::new())
        }
        async fn set_secrets(
            &self,
            _: Uuid,
            _: Uuid,
            _: &[u8],
            _: Option<&str>,
        ) -> Result<bool, Infallible> {
            Ok(false)
        }
        async fn delete(&self, _: Uuid, _: Uuid) -> Result<bool, Infallible> {
            Ok(false)
        }
        async fn set_access(
            &self,
            _: Uuid,
            _: Uuid,
            _: &[ReadPath],
            _: &[WriteOperation],
            _: Option<&str>,
        ) -> Result<bool, Infallible> {
            Ok(false)
        }
        async fn set_token_url(
            &self,
            _: Uuid,
            _: Uuid,
            _: &str,
            _: Option<&str>,
        ) -> Result<bool, Infallible> {
            Ok(false)
        }
        async fn take_call(
            &self,
            _: Uuid,
            _: i32,
            _: i32,
        ) -> Result<custom_connections::domain::ports::CallSlot, Infallible> {
            Ok(custom_connections::domain::ports::CallSlot::Taken)
        }
        async fn members_may_create(&self, _: Uuid) -> Result<bool, Infallible> {
            Ok(true)
        }
        async fn insert_within(
            &self,
            _: &custom_connections::domain::models::StoredConnection,
            _: usize,
            _: bool,
        ) -> Result<custom_connections::domain::ports::InsertOutcome, Infallible> {
            Ok(custom_connections::domain::ports::InsertOutcome::Inserted)
        }
        async fn set_members_may_create(
            &self,
            _: Uuid,
            _: bool,
            _: &str,
        ) -> Result<(), Infallible> {
            Ok(())
        }
    }

    /// Do-not-contact as the host's gate answers it, by the recipients a
    /// call's arguments name: a held phone is refused, a recipient it
    /// cannot read is refused, anyone else passes. It records each check.
    #[derive(Default)]
    struct Dnd {
        checked: Mutex<Vec<(String, Value)>>,
    }

    const HELD_PHONE: &str = "+15550001111";

    /// Holds person writes: answers `verdict`, records what it was asked.
    struct Holds {
        verdict: Mutex<crate::domain::run::ports::PersonWriteVerdict>,
        asked: Mutex<Vec<crate::domain::run::ports::PersonWrite>>,
    }

    impl Default for Holds {
        fn default() -> Self {
            Self {
                verdict: Mutex::new(crate::domain::run::ports::PersonWriteVerdict::NotSent(
                    crate::domain::run::ports::NO_PERSON_WRITE_HOLDS.to_owned(),
                )),
                asked: Mutex::default(),
            }
        }
    }

    #[async_trait]
    impl crate::domain::run::ports::PersonWriteHolds for Holds {
        async fn admit(
            &self,
            write: &crate::domain::run::ports::PersonWrite,
        ) -> crate::domain::run::ports::PersonWriteVerdict {
            self.asked.lock().unwrap().push(write.clone());
            self.verdict.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl crate::domain::run::ports::WorkerConnections for Dnd {
        async fn read_only(&self, _app: &str, _action: &str) -> Option<bool> {
            None
        }
        async fn check_send(
            &self,
            _user: &MacroUserIdStr<'static>,
            _tool: &str,
            _arguments: &Value,
        ) -> Result<(), String> {
            Err("not used".to_owned())
        }
        async fn check_fetch_send(
            &self,
            _user: &MacroUserIdStr<'static>,
            tool: &str,
            arguments: &Value,
        ) -> Result<(), String> {
            self.checked
                .lock()
                .unwrap()
                .push((tool.to_owned(), arguments.clone()));
            let recipients: Vec<String> = arguments
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(key, _)| {
                    ["to", "phone", "email", "recipients"].contains(&key.as_str())
                        || key.ends_with("_phone")
                        || key.ends_with("_email")
                })
                .flat_map(|(_, value)| match value {
                    Value::Array(items) => items.clone(),
                    other => vec![other.clone()],
                })
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect();
            if recipients.iter().any(|recipient| recipient == HELD_PHONE) {
                return Err(
                    "Nothing was sent. Someone this reaches asked not to be contacted.".to_owned(),
                );
            }
            if recipients.iter().any(|recipient| recipient == "unknown") {
                return Err("Nothing was sent. Who this reaches cannot be checked.".to_owned());
            }
            Ok(())
        }
        async fn admit(
            &self,
            _user: &MacroUserIdStr<'static>,
            _tool: &str,
            _unattended: bool,
        ) -> Result<crate::domain::run::models::ConnectionGate, Report> {
            Err(rootcause::report!("not used").into_dynamic())
        }
        async fn finish(&self, _user: &MacroUserIdStr<'static>, _charge: String, _succeeded: bool) {
        }
        async fn execute(
            &self,
            _user: &MacroUserIdStr<'static>,
            _app: &str,
            _action: &str,
            _arguments: &Value,
        ) -> Result<
            crate::domain::run::models::ConnectionAnswer,
            crate::domain::run::models::ConnectionFailure,
        > {
            Err(crate::domain::run::models::ConnectionFailure::Unavailable)
        }
    }

    struct PlainSealer;

    #[async_trait]
    impl SecretSealer for PlainSealer {
        async fn seal(&self, context: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, Report> {
            Ok([context, plaintext].concat())
        }
        async fn open(&self, context: &[u8], sealed: &[u8]) -> Result<Vec<u8>, Report> {
            sealed
                .strip_prefix(context)
                .map(<[u8]>::to_vec)
                .ok_or_else(|| rootcause::report!("wrong context").into_dynamic())
        }
    }

    #[derive(Clone, Default)]
    struct Transport(Arc<Mutex<Vec<OutboundRequest>>>);

    impl HttpTransport for Transport {
        async fn send(&self, request: OutboundRequest) -> Result<OutboundResponse, TransportError> {
            self.0.lock().unwrap().push(request);
            Ok(OutboundResponse {
                status: 200,
                content_type: Some("application/json".to_owned()),
                body: br#"{"loans":[1,2]}"#.to_vec(),
            })
        }
        fn max_response_bytes(&self) -> usize {
            1024 * 1024
        }
        fn timeout(&self) -> Duration {
            Duration::from_secs(20)
        }
    }

    struct Outside {
        gate: OutsideGate,
        asked: Mutex<Vec<OutsideCall>>,
        finished: Mutex<Vec<(Uuid, bool)>>,
    }

    #[async_trait]
    impl WorkerOutsideMeter for Outside {
        async fn admit(&self, call: &OutsideCall) -> Result<OutsideGate, Report> {
            self.asked.lock().unwrap().push(call.clone());
            Ok(self.gate.clone())
        }
        async fn finish(&self, _user: &MacroUserIdStr<'static>, charge: Uuid, succeeded: bool) {
            self.finished.lock().unwrap().push((charge, succeeded));
        }
    }

    /// The connection's change that reaches no one.
    fn add_note() -> WriteOperation {
        WriteOperation {
            method: FetchMethod::Post,
            path: "/v1/loans/{id}/notes".to_owned(),
            description: "Add a note to a loan".to_owned(),
            reaches_people: false,
        }
    }

    /// The connection's change that reaches people.
    fn text_borrower() -> WriteOperation {
        WriteOperation {
            method: FetchMethod::Post,
            path: "/v1/loans/{id}/borrower-texts".to_owned(),
            description: "Text the borrower".to_owned(),
            reaches_people: true,
        }
    }

    /// The manifest entry for `operation` of `connection`.
    fn declared(
        connection: Uuid,
        operation: &WriteOperation,
    ) -> crate::domain::models::DeclaredOperation {
        crate::domain::models::DeclaredOperation {
            connection,
            method: operation.method,
            path: operation.path.clone(),
            description: operation.description.clone(),
        }
    }

    fn connection(team: Uuid) -> StoredConnection {
        let id = Uuid::now_v7();
        StoredConnection {
            connection: CustomConnection {
                id,
                team_id: team,
                name: "Lender".to_owned(),
                hosts: vec!["api.example.com".to_owned()],
                auth: AuthSettings {
                    kind: AuthKind::Bearer,
                    header_name: None,
                    token_url: None,
                    scope: None,
                },
                token_host: None,
                read_paths: vec![
                    ReadPath {
                        path: "/v1/loans".to_owned(),
                        description: "List loans".to_owned(),
                    },
                    ReadPath {
                        path: "/v1/loans/{id}".to_owned(),
                        description: "Look up a loan".to_owned(),
                    },
                ],
                operations: vec![add_note(), text_borrower()],
                access_confirmed: true,
                field_guides: Vec::new(),
                test_path: None,
                secret_version: 0,
                created_by: None,
                created_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
            },
            sealed: Some(
                [
                    seal_context(team, id).as_slice(),
                    br#"{"token":"tok-SECRET-worker"}"#.as_slice(),
                ]
                .concat(),
            ),
        }
    }

    /// A program that fetches through the connection named in its input,
    /// and through one its manifest does not name.
    fn fetches() -> Script {
        Box::new(|service, program| {
            Box::pin(async move {
                let connection: Uuid =
                    serde_json::from_value(program.input["connection"].clone()).unwrap();
                let request = |connection| FetchRequest {
                    connection,
                    method: None,
                    path: "/v1/loans".to_owned(),
                    host: None,
                    query: None,
                    headers: None,
                    body: None,
                };
                let declared = service
                    .fetch(&program.token, program.run_id, request(connection))
                    .await;
                let undeclared = service
                    .fetch(&program.token, program.run_id, request(Uuid::now_v7()))
                    .await;
                succeeded(json!({
                    "declared": declared.map_err(|error| error.to_string()),
                    "undeclared": matches!(undeclared, Err(WorkerError::Undeclared(_))),
                }))
            })
        })
    }

    struct FetchSetup {
        workers: WorkerServiceImpl<
            PgWorkerRepo,
            EntityAccessServiceImpl<PgAccessRepository>,
            OpensIntake,
        >,
        runs: Arc<Service>,
        transport: Transport,
        connections: Connections,
        dnd: Arc<Dnd>,
        holds: Arc<Holds>,
    }

    fn fetch_setup(pool: &PgPool, outside: Arc<Outside>) -> FetchSetup {
        fetch_setup_with(pool, outside, fetches())
    }

    fn fetch_setup_with(pool: &PgPool, outside: Arc<Outside>, script: Script) -> FetchSetup {
        let access = Arc::new(EntityAccessServiceImpl::new(PgAccessRepository::new(
            pool.clone(),
        )));
        let connections = Connections::default();
        let transport = Transport::default();
        let sandbox = Arc::new(Sandbox {
            service: OnceLock::new(),
            script,
            programs: Mutex::default(),
        });
        let dnd = Arc::new(Dnd::default());
        let holds = Arc::new(Holds::default());
        let runs = Arc::new(
            WorkerRunServiceImpl::new(
                PgWorkerRepo::new(pool.clone()),
                PgRunRepo::new(pool.clone()),
                access.clone(),
                OpensIntake::default(),
                Meter::answering(charged()),
                Arc::new(ProcessRunTokens::new()),
                sandbox.clone(),
            )
            .with_connections(dnd.clone())
            .with_custom_connections(
                Arc::new(FetchServiceImpl::new(
                    connections.clone(),
                    Arc::new(PlainSealer),
                    transport.clone(),
                )),
                outside,
            )
            .with_person_write_holds(holds.clone()),
        );
        sandbox.service.set(Arc::downgrade(&runs)).ok();
        FetchSetup {
            workers: WorkerServiceImpl::new(
                PgWorkerRepo::new(pool.clone()),
                access,
                OpensIntake::default(),
            )
            .with_connections(Arc::new(RepoConnectionTeams(connections.clone()))),
            runs,
            transport,
            connections,
            dnd,
            holds,
        }
    }

    async fn worker_calling(setup: &FetchSetup, connection: Uuid) -> Result<Uuid, WorkerError> {
        let mut manifest = reads_intake();
        manifest.custom_connections = vec![connection];
        worker_with(setup, manifest).await
    }

    async fn worker_with(
        setup: &FetchSetup,
        manifest: WorkerManifest,
    ) -> Result<Uuid, WorkerError> {
        setup
            .workers
            .create(
                user("alice"),
                CreateWorker {
                    name: "Loan poller".to_owned(),
                    source: "export async function main() {}".to_owned(),
                    manifest,
                    sharing: Some(WorkerSharing::Team),
                    note: None,
                },
            )
            .await
            .map(|worker| worker.id)
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_fetch_is_admitted_as_an_outside_action_before_it_is_sent(pool: PgPool) {
        let charge = Uuid::now_v7();
        let outside = Arc::new(Outside {
            gate: OutsideGate::Run {
                charge: Some(charge),
            },
            asked: Mutex::default(),
            finished: Mutex::default(),
        });
        let setup = fetch_setup(&pool, outside.clone());
        let stored = connection(TEAM_A);
        setup.connections.insert(&stored).await.unwrap();
        let worker = worker_calling(&setup, stored.connection.id).await.unwrap();

        let run = setup
            .runs
            .run(
                worker,
                RunAs::Caller(user("alice")),
                manual(json!({"connection": stored.connection.id})),
            )
            .await
            .unwrap();

        let result = run.result.clone().unwrap();
        assert_eq!(
            result["declared"]["Ok"]["json"],
            json!({"loans": [1, 2]}),
            "{result}"
        );
        assert_eq!(result["undeclared"], json!(true));
        let asked = outside.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 1, "only the declared call reaches the meter");
        assert_eq!(asked[0].tool, "custom_connection:api.example.com");
        assert_eq!(asked[0].run_id, run.id);
        assert!(!asked[0].unattended);
        assert_eq!(
            outside.finished.lock().unwrap().clone(),
            vec![(charge, true)]
        );
        let sent = setup.transport.0.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].headers.contains(&(
            "authorization".to_owned(),
            "Bearer tok-SECRET-worker".to_owned()
        )));
        // The login is added by the server and never handed to the program.
        let stored_run = serde_json::to_string(&run.result).unwrap();
        assert!(!stored_run.contains("tok-SECRET-worker"));
        assert_eq!(run.api_calls, 2);
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_fetch_from_a_run_with_nobody_signed_in_is_metered_as_unattended(pool: PgPool) {
        let outside = Arc::new(Outside {
            gate: OutsideGate::Run { charge: None },
            asked: Mutex::default(),
            finished: Mutex::default(),
        });
        let setup = fetch_setup(&pool, outside.clone());
        let stored = connection(TEAM_A);
        setup.connections.insert(&stored).await.unwrap();
        let worker = worker_calling(&setup, stored.connection.id).await.unwrap();
        let mut manifest = reads_intake();
        manifest.custom_connections = vec![stored.connection.id];
        PgWorkerRepo::new(pool.clone())
            .set_consent(
                worker,
                &user("alice"),
                &crate::domain::models::WorkerConsent {
                    rights: manifest.rights(),
                    approved_version: Some(1),
                },
            )
            .await
            .unwrap();

        // A manual run through an API token, an SDK token or an agent: the
        // signed run token says nobody is waiting, whatever the trigger.
        let run = setup
            .runs
            .run(
                worker,
                RunAs::UnattendedCaller(user("alice")),
                manual(json!({"connection": stored.connection.id})),
            )
            .await
            .unwrap();

        assert_eq!(run.status, RunStatus::Succeeded, "{:?}", run.error);
        let asked = outside.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].unattended, "metered as unattended");
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_refused_admission_sends_nothing(pool: PgPool) {
        let outside = Arc::new(Outside {
            gate: OutsideGate::Refuse("Nothing was sent. Out of credits.".to_owned()),
            asked: Mutex::default(),
            finished: Mutex::default(),
        });
        let setup = fetch_setup(&pool, outside.clone());
        let stored = connection(TEAM_A);
        setup.connections.insert(&stored).await.unwrap();
        let worker = worker_calling(&setup, stored.connection.id).await.unwrap();

        let run = setup
            .runs
            .run(
                worker,
                RunAs::Caller(user("alice")),
                manual(json!({"connection": stored.connection.id})),
            )
            .await
            .unwrap();

        let result = run.result.unwrap();
        assert_eq!(
            result["declared"]["Err"],
            json!("Nothing was sent. Out of credits.")
        );
        assert_eq!(outside.asked.lock().unwrap().len(), 1);
        assert!(outside.finished.lock().unwrap().is_empty());
        assert!(
            setup.transport.0.lock().unwrap().is_empty(),
            "nothing was sent"
        );
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_manifest_names_only_its_teams_connections(pool: PgPool) {
        let outside = Arc::new(Outside {
            gate: OutsideGate::Run { charge: None },
            asked: Mutex::default(),
            finished: Mutex::default(),
        });
        let setup = fetch_setup(&pool, outside);
        let other_team = connection(Uuid::from_u128(0xb000_0000_0000_0000_0000_0000_0000_000b));
        setup.connections.insert(&other_team).await.unwrap();

        let refused = worker_calling(&setup, other_team.connection.id).await;
        assert!(
            matches!(refused, Err(WorkerError::Invalid(_))),
            "{refused:?}"
        );
        let unknown = worker_calling(&setup, Uuid::now_v7()).await;
        assert!(matches!(unknown, Err(WorkerError::Invalid(_))));
    }

    /// A signing secret connection of `team` holding `secret`.
    fn signing(team: Uuid, secret: &str) -> StoredConnection {
        let mut stored = connection(team);
        stored.connection.auth.kind = AuthKind::SigningSecret;
        let body = serde_json::to_vec(&json!({ "signingSecret": secret })).unwrap();
        stored.sealed = Some(
            [
                seal_context(team, stored.connection.id).as_slice(),
                body.as_slice(),
            ]
            .concat(),
        );
        stored
    }

    fn hex_signature(secret: &str, body: &str) -> String {
        use hmac::Mac;
        let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(body.as_bytes());
        hex::encode(mac.finalize().into_bytes())
    }

    /// A program checking deliveries against the connections in its input.
    fn verifies() -> Script {
        Box::new(|service, program| {
            Box::pin(async move {
                let id = |name: &str| -> Uuid {
                    serde_json::from_value(program.input[name].clone()).unwrap()
                };
                let body = r#"{"loan":"L-1"}"#.to_owned();
                let check = |connection: Uuid, signature: String| VerifySignature {
                    connection,
                    body: body.clone(),
                    signature,
                    algo: Default::default(),
                    encoding: Default::default(),
                    prefix: Some("sha256=".to_owned()),
                };
                let good = format!("sha256={}", hex_signature("whsec-SECRET", &body));
                let valid = service
                    .verify_signature(
                        &program.token,
                        program.run_id,
                        check(id("signing"), good.clone()),
                    )
                    .await;
                let forged = service
                    .verify_signature(
                        &program.token,
                        program.run_id,
                        check(
                            id("signing"),
                            format!("sha256={}", hex_signature("guess", &body)),
                        ),
                    )
                    .await;
                let wrong_kind = service
                    .verify_signature(
                        &program.token,
                        program.run_id,
                        check(id("bearer"), good.clone()),
                    )
                    .await;
                let undeclared = service
                    .verify_signature(&program.token, program.run_id, check(id("other"), good))
                    .await;
                succeeded(json!({
                    "valid": valid.map(|verdict| verdict.valid).map_err(|error| error.to_string()),
                    "forged": forged.map(|verdict| verdict.valid).map_err(|error| error.to_string()),
                    "wrongKind": matches!(wrong_kind, Err(WorkerError::Invalid(_))),
                    "undeclared": matches!(undeclared, Err(WorkerError::Undeclared(_))),
                }))
            })
        })
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_signature_is_checked_in_the_host_against_a_declared_connection(pool: PgPool) {
        let outside = Arc::new(Outside {
            gate: OutsideGate::Run { charge: None },
            asked: Mutex::default(),
            finished: Mutex::default(),
        });
        let setup = fetch_setup_with(&pool, outside.clone(), verifies());
        let signing = signing(TEAM_A, "whsec-SECRET");
        let bearer = connection(TEAM_A);
        let other = signing_other_team();
        for stored in [&signing, &bearer, &other] {
            setup.connections.insert(stored).await.unwrap();
        }
        let mut manifest = reads_intake();
        manifest.custom_connections = vec![signing.connection.id, bearer.connection.id];
        let worker = setup
            .workers
            .create(
                user("alice"),
                CreateWorker {
                    name: "Delivery checker".to_owned(),
                    source: "export async function main() {}".to_owned(),
                    manifest,
                    sharing: Some(WorkerSharing::Team),
                    note: None,
                },
            )
            .await
            .unwrap()
            .id;

        let run = setup
            .runs
            .run(
                worker,
                RunAs::Caller(user("alice")),
                manual(json!({
                    "signing": signing.connection.id,
                    "bearer": bearer.connection.id,
                    "other": other.connection.id,
                })),
            )
            .await
            .unwrap();

        let result = run.result.clone().unwrap();
        assert_eq!(result["valid"], json!({ "Ok": true }), "{result}");
        assert_eq!(result["forged"], json!({ "Ok": false }));
        assert_eq!(result["wrongKind"], json!(true));
        assert_eq!(result["undeclared"], json!(true));
        // Nothing was sent, nothing was metered, and the secret is nowhere in
        // what the program got back.
        assert!(setup.transport.0.lock().unwrap().is_empty());
        assert!(outside.asked.lock().unwrap().is_empty());
        assert!(
            !serde_json::to_string(&run.result)
                .unwrap()
                .contains("whsec-SECRET")
        );
    }

    fn signing_other_team() -> StoredConnection {
        signing(
            Uuid::from_u128(0xb000_0000_0000_0000_0000_0000_0000_000b),
            "other-SECRET",
        )
    }

    /// A program making the one fetch its input describes.
    fn fetches_from_input() -> Script {
        Box::new(|service, program| {
            Box::pin(async move {
                let request: FetchRequest =
                    serde_json::from_value(program.input["request"].clone()).unwrap();
                let answer = service
                    .fetch(&program.token, program.run_id, request)
                    .await
                    .map(|response| response.status)
                    .map_err(|error| error.to_string());
                succeeded(json!({ "answer": answer }))
            })
        })
    }

    /// Run `who`'s fetch of `request` through the connection, by a worker
    /// declaring the change that adds a note; the answer and how many
    /// requests left.
    async fn write_through(pool: &PgPool, who: &str, request: Value) -> (Value, usize, FetchSetup) {
        write_through_with(pool, who, request, |_| {}).await
    }

    /// [`write_through`], with the stored connection changed by `change`
    /// after the worker was saved and allowed.
    async fn write_through_with(
        pool: &PgPool,
        who: &str,
        request: Value,
        change: impl FnOnce(&mut StoredConnection),
    ) -> (Value, usize, FetchSetup) {
        let outside = Arc::new(Outside {
            gate: OutsideGate::Run { charge: None },
            asked: Mutex::default(),
            finished: Mutex::default(),
        });
        let setup = fetch_setup_with(pool, outside, fetches_from_input());
        let mut stored = connection(TEAM_A);
        setup.connections.insert(&stored).await.unwrap();
        let id = stored.connection.id;
        let mut manifest = reads_intake();
        manifest.custom_connections = vec![id];
        manifest.custom_operations = vec![declared(id, &add_note())];
        let worker = worker_with(&setup, manifest.clone()).await.unwrap();
        if who != "alice" {
            PgWorkerRepo::new(pool.clone())
                .set_consent(
                    worker,
                    &user(who),
                    &crate::domain::models::WorkerConsent {
                        rights: manifest.rights(),
                        approved_version: None,
                    },
                )
                .await
                .unwrap();
        }
        change(&mut stored);
        setup.connections.insert(&stored).await.unwrap();
        let mut request = request;
        request["connection"] = json!(id);
        let run = setup
            .runs
            .run(
                worker,
                RunAs::Caller(user(who)),
                manual(json!({ "request": request })),
            )
            .await
            .unwrap();
        let answer = run.result.unwrap()["answer"].clone();
        let sent = setup.transport.0.lock().unwrap().len();
        (answer, sent, setup)
    }

    fn refusal(answer: &Value) -> &str {
        answer["Err"].as_str().unwrap_or_default()
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_text_to_a_phone_is_refused_and_nothing_is_sent(pool: PgPool) {
        let (answer, sent, setup) = write_through(
            &pool,
            "alice",
            json!({"method": "POST", "path": "/v1/loans/L-1/notes", "body": {"phone": HELD_PHONE, "note": "hi"}}),
        )
        .await;
        assert!(refusal(&answer).contains("Nothing was sent"), "{answer}");
        assert_eq!(sent, 0);
        assert!(setup.dnd.checked.lock().unwrap().is_empty());
        assert!(setup.holds.asked.lock().unwrap().is_empty());
    }

    /// A write naming a person is held for its person's approval, not
    /// refused: nothing goes out while it waits, and the hold carries the
    /// exact host, path and fields.
    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_change_naming_a_person_is_held_and_nothing_is_sent(pool: PgPool) {
        let body = json!({"note": "hi", "borrower": {"contactEmail": "a@example.com"}});
        let (answer, sent, setup) = write_through_held(
            &pool,
            crate::domain::run::ports::PersonWriteVerdict::NotSent(
                "Waiting for your approval: nothing was sent yet.".to_owned(),
            ),
            json!({"method": "POST", "path": "/v1/loans/L-1/notes", "body": body}),
        )
        .await;
        assert!(
            refusal(&answer).contains("Waiting for your approval"),
            "{answer}"
        );
        assert_eq!(sent, 0);
        // Do-not-contact ran first, and the hold names the exact call.
        assert!(!setup.dnd.checked.lock().unwrap().is_empty());
        let asked = setup.holds.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].user, user("alice"));
        assert_eq!(asked[0].call["path"], json!("/v1/loans/L-1/notes"));
        assert_eq!(asked[0].call["method"], json!("POST"));
        assert_eq!(asked[0].call["reaches"], json!(["a@example.com"]));
        assert!(
            asked[0].summary.contains("a@example.com"),
            "{}",
            asked[0].summary
        );
    }

    /// Once its person approved the exact call, it goes out once.
    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn an_approved_change_naming_a_person_is_sent_once(pool: PgPool) {
        let (answer, sent, setup) = write_through_held(
            &pool,
            crate::domain::run::ports::PersonWriteVerdict::Send,
            json!({"method": "POST", "path": "/v1/loans/L-1/notes", "body": {"note": "hi", "contactEmail": "a@example.com"}}),
        )
        .await;
        assert!(answer.get("Ok").is_some(), "{answer}");
        assert_eq!(sent, 1);
        assert_eq!(setup.holds.asked.lock().unwrap().len(), 1);
    }

    /// A person on the do-not-contact list is refused before anything is
    /// held: approving cannot reach them.
    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_do_not_contact_person_is_refused_before_any_hold(pool: PgPool) {
        let (answer, sent, setup) = write_through_held(
            &pool,
            crate::domain::run::ports::PersonWriteVerdict::Send,
            json!({"method": "POST", "path": "/v1/loans/L-1/notes", "body": {"note": "hi", "contactPhone": HELD_PHONE}}),
        )
        .await;
        assert!(
            refusal(&answer).contains("asked not to be contacted"),
            "{answer}"
        );
        assert_eq!(sent, 0);
        assert!(setup.holds.asked.lock().unwrap().is_empty());
    }

    /// [`write_through`] as alice, with holds answering `verdict`.
    async fn write_through_held(
        pool: &PgPool,
        verdict: crate::domain::run::ports::PersonWriteVerdict,
        request: Value,
    ) -> (Value, usize, FetchSetup) {
        let outside = Arc::new(Outside {
            gate: OutsideGate::Run { charge: None },
            asked: Mutex::default(),
            finished: Mutex::default(),
        });
        let setup = fetch_setup_with(pool, outside, fetches_from_input());
        *setup.holds.verdict.lock().unwrap() = verdict;
        let stored = connection(TEAM_A);
        setup.connections.insert(&stored).await.unwrap();
        let id = stored.connection.id;
        let mut manifest = reads_intake();
        manifest.custom_connections = vec![id];
        manifest.custom_operations = vec![declared(id, &add_note())];
        let worker = worker_with(&setup, manifest).await.unwrap();
        let mut request = request;
        request["connection"] = json!(id);
        let run = setup
            .runs
            .run(
                worker,
                RunAs::Caller(user("alice")),
                manual(json!({ "request": request })),
            )
            .await
            .unwrap();
        let answer = run.result.unwrap()["answer"].clone();
        let sent = setup.transport.0.lock().unwrap().len();
        (answer, sent, setup)
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn an_undeclared_call_is_refused_before_anyone_is_checked(pool: PgPool) {
        for request in [
            // A texting address the connection never declared.
            json!({"method": "POST", "path": "/v2/sms/send", "body": {"note": "x"}}),
            // A declared path with another method.
            json!({"method": "PUT", "path": "/v1/loans/L-1/notes", "body": {"note": "x"}}),
            // A read of an undeclared path.
            json!({"method": "GET", "path": "/v1/send"}),
            json!({"method": "GET", "path": "/v1/loans/L-1/notes"}),
        ] {
            let (answer, sent, setup) = write_through(&pool, "alice", request.clone()).await;
            assert!(
                refusal(&answer).contains("does not allow"),
                "{request}: {answer}"
            );
            assert_eq!(sent, 0);
            assert!(setup.dnd.checked.lock().unwrap().is_empty());
        }
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_declared_change_that_reaches_people_never_runs(pool: PgPool) {
        let (answer, sent, _) = write_through(
            &pool,
            "alice",
            json!({"method": "POST", "path": "/v1/loans/L-1/borrower-texts", "body": {"note": "x"}}),
        )
        .await;
        assert!(
            refusal(&answer).contains("Messaging or texting people"),
            "{answer}"
        );
        assert_eq!(sent, 0);
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_read_cannot_carry_a_body_a_person_or_an_action(pool: PgPool) {
        for request in [
            json!({"method": "GET", "path": "/v1/loans", "body": {"a": 1}}),
            json!({"method": "GET", "path": "/v1/loans", "query": {"phone": HELD_PHONE}}),
            json!({"method": "GET", "path": "/v1/loans", "query": {"action": "send"}}),
            json!({"method": "HEAD", "path": "/v1/loans", "query": {"sendAction": "1"}}),
        ] {
            let (answer, sent, setup) = write_through(&pool, "alice", request.clone()).await;
            assert!(answer.get("Err").is_some(), "{request}: {answer}");
            assert_eq!(sent, 0);
            assert!(setup.dnd.checked.lock().unwrap().is_empty());
        }
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_phone_number_under_any_name_passes_do_not_contact(pool: PgPool) {
        let (answer, sent, setup) = write_through(
            &pool,
            "alice",
            json!({"method": "POST", "path": "/v1/loans/L-1/notes", "body": {"note": HELD_PHONE}}),
        )
        .await;
        assert!(refusal(&answer).contains("Nothing was sent"), "{answer}");
        assert_eq!(sent, 0);
        let checked = setup.dnd.checked.lock().unwrap().clone();
        assert!(
            checked
                .iter()
                .any(|(tool, arguments)| tool == "custom_connection:SEND_SMS"
                    && arguments["to_phone"] == json!([HELD_PHONE])),
            "{checked:?}"
        );
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn times_and_loan_numbers_are_not_read_as_phones(pool: PgPool) {
        let (answer, sent, setup) = write_through(
            &pool,
            "alice",
            json!({"method": "POST", "path": "/v1/loans/L-1/notes", "body": {
                "note": "docs in",
                "updatedAt": 1_794_850_974_393_u64,
                "sentMs": "1794850974393",
                "loanNumber": "LN-2026-0042",
                "fileNumber": 202_611_160_042_u64,
            }}),
        )
        .await;
        assert_eq!(answer, json!({"Ok": 200}), "{answer}");
        assert_eq!(sent, 1);
        let checked = setup.dnd.checked.lock().unwrap().clone();
        assert!(
            checked
                .iter()
                .all(|(tool, _)| tool == "custom_connection:WRITE"),
            "{checked:?}"
        );
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_change_naming_a_contact_or_number_to_reach_is_refused(pool: PgPool) {
        for body in [
            json!({"note": "x", "to_number": "5550002222"}),
            json!({"note": "x", "phone_number": "5550002222"}),
            json!({"note": "x", "contactId": "C-1"}),
        ] {
            let (answer, sent, _) = write_through(
                &pool,
                "alice",
                json!({"method": "POST", "path": "/v1/loans/L-1/notes", "body": body.clone()}),
            )
            .await;
            // Refused as texting, or (a contact id) not sent while no
            // approval can be asked for.
            assert!(
                refusal(&answer).contains("Nothing was sent"),
                "{body}: {answer}"
            );
            assert_eq!(sent, 0);
        }
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_held_phone_under_a_number_key_is_refused(pool: PgPool) {
        let (answer, sent, _) = write_through(
            &pool,
            "alice",
            json!({"method": "POST", "path": "/v1/loans/L-1/notes", "body": {"note": "x", "number": HELD_PHONE}}),
        )
        .await;
        assert!(refusal(&answer).contains("Nothing was sent"), "{answer}");
        assert_eq!(sent, 0);
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_held_phone_as_a_dialing_link_is_refused(pool: PgPool) {
        for link in [format!("tel:{HELD_PHONE}"), format!("sms:{HELD_PHONE}")] {
            let (answer, sent, setup) = write_through(
                &pool,
                "alice",
                json!({"method": "POST", "path": "/v1/loans/L-1/notes", "body": {"note": "x", "link": link}}),
            )
            .await;
            assert!(
                refusal(&answer).contains("Nothing was sent"),
                "{link}: {answer}"
            );
            assert_eq!(sent, 0);
            let checked = setup.dnd.checked.lock().unwrap().clone();
            assert!(
                checked
                    .iter()
                    .any(|(tool, _)| tool == "custom_connection:SEND_SMS"),
                "{checked:?}"
            );
        }
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_held_phone_in_the_path_passes_do_not_contact(pool: PgPool) {
        let (answer, sent, setup) = write_through(
            &pool,
            "alice",
            json!({"method": "POST", "path": format!("/v1/loans/{HELD_PHONE}/notes"), "body": {"note": "x"}}),
        )
        .await;
        assert!(refusal(&answer).contains("Nothing was sent"), "{answer}");
        assert_eq!(sent, 0);
        let checked = setup.dnd.checked.lock().unwrap().clone();
        assert!(
            checked
                .iter()
                .any(|(tool, arguments)| tool == "custom_connection:SEND_SMS"
                    && arguments["to_phone"] == json!([HELD_PHONE])),
            "{checked:?}"
        );
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_declared_change_naming_nobody_passes_for_an_admin(pool: PgPool) {
        let (answer, sent, setup) = write_through(
            &pool,
            "alice",
            json!({"method": "POST", "path": "/v1/loans/L-1/notes", "body": {"note": "docs in"}}),
        )
        .await;
        assert_eq!(answer, json!({"Ok": 200}), "{answer}");
        assert_eq!(sent, 1);
        assert_eq!(setup.dnd.checked.lock().unwrap().len(), 1);
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_members_run_reads_but_never_writes(pool: PgPool) {
        let (answer, sent, _) = write_through(
            &pool,
            "bob",
            json!({"method": "POST", "path": "/v1/loans/L-1/notes", "body": {"note": "x"}}),
        )
        .await;
        assert!(refusal(&answer).contains("owner or admin"), "{answer}");
        assert_eq!(sent, 0);
        let (answer, sent, _) =
            write_through(&pool, "bob", json!({"method": "GET", "path": "/v1/loans"})).await;
        assert_eq!(answer, json!({"Ok": 200}), "{answer}");
        assert_eq!(sent, 1);
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_change_the_connection_reworded_after_allowing_is_refused(pool: PgPool) {
        let (answer, sent, _) = write_through_with(
            &pool,
            "alice",
            json!({"method": "POST", "path": "/v1/loans/L-1/notes", "body": {"note": "x"}}),
            |stored| stored.connection.operations[0].description = "Close the loan".to_owned(),
        )
        .await;
        assert!(refusal(&answer).contains("did not declare"), "{answer}");
        assert_eq!(sent, 0);
    }

    #[sqlx::test(
        migrator = "MACRO_DB_MIGRATIONS",
        fixtures("../../../fixtures/teams.sql")
    )]
    async fn a_manifest_declares_only_confirmed_changes_that_reach_no_one(pool: PgPool) {
        let outside = Arc::new(Outside {
            gate: OutsideGate::Run { charge: None },
            asked: Mutex::default(),
            finished: Mutex::default(),
        });
        let setup = fetch_setup(&pool, outside);
        let stored = connection(TEAM_A);
        setup.connections.insert(&stored).await.unwrap();
        let id = stored.connection.id;
        let with = |operation: crate::domain::models::DeclaredOperation| {
            let mut manifest = reads_intake();
            manifest.custom_connections = vec![id];
            manifest.custom_operations = vec![operation];
            manifest
        };
        // Reaches people.
        let refused = worker_with(&setup, with(declared(id, &text_borrower()))).await;
        assert!(
            matches!(refused, Err(WorkerError::Invalid(_))),
            "{refused:?}"
        );
        // Not one of the connection's changes.
        let mut other = declared(id, &add_note());
        other.path = "/v1/loans/{id}/close".to_owned();
        assert!(matches!(
            worker_with(&setup, with(other)).await,
            Err(WorkerError::Invalid(_))
        ));
        // A connection the manifest does not list.
        let mut elsewhere = with(declared(id, &add_note()));
        elsewhere.custom_connections.clear();
        assert!(matches!(
            worker_with(&setup, elsewhere).await,
            Err(WorkerError::Invalid(_))
        ));
        // Not yet confirmed by a person.
        let mut unconfirmed = connection(TEAM_A);
        unconfirmed.connection.access_confirmed = false;
        setup.connections.insert(&unconfirmed).await.unwrap();
        let uid = unconfirmed.connection.id;
        let mut manifest = reads_intake();
        manifest.custom_connections = vec![uid];
        manifest.custom_operations = vec![declared(uid, &add_note())];
        assert!(matches!(
            worker_with(&setup, manifest).await,
            Err(WorkerError::Invalid(_))
        ));
        // A confirmed change gets the connection's own description.
        let mut asked = declared(id, &add_note());
        asked.description = "Something else".to_owned();
        let saved = worker_with(&setup, with(asked)).await.unwrap();
        let version = PgWorkerRepo::new(pool.clone())
            .get_version(saved, 1)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            version.manifest.custom_operations,
            vec![declared(id, &add_note())]
        );
    }

    #[test]
    fn a_consent_covers_the_connections_a_version_names() {
        let mut first = reads_intake();
        first.custom_connections = vec![Uuid::from_u128(2), Uuid::from_u128(1)];
        let mut reordered = reads_intake();
        reordered.custom_connections = vec![Uuid::from_u128(1), Uuid::from_u128(2)];
        let mut more = reordered.clone();
        more.custom_connections.push(Uuid::from_u128(3));
        assert_eq!(first.rights(), reordered.rights());
        assert_ne!(
            first.rights(),
            more.rights(),
            "a new connection needs a new consent"
        );
        assert_ne!(reads_intake().rights(), first.rights());
        let mut repeated = reordered.clone();
        repeated.custom_connections.push(Uuid::from_u128(1));
        assert_eq!(
            repeated.rights(),
            first.rights(),
            "a repeated id is one right"
        );
        // A change to the custom connection changes needs a new consent,
        // and so does a reworded one.
        let note = crate::domain::models::DeclaredOperation {
            connection: Uuid::from_u128(1),
            method: FetchMethod::Post,
            path: "/v1/loans/{id}/notes".to_owned(),
            description: "Add a note to a loan".to_owned(),
        };
        let mut changes = reordered.clone();
        changes.custom_operations = vec![note.clone()];
        assert_ne!(changes.rights(), reordered.rights());
        let mut reworded = changes.clone();
        reworded.custom_operations[0].description = "Close the loan".to_owned();
        assert_ne!(reworded.rights(), changes.rights());
        let mut twice = changes.clone();
        twice.custom_operations.push(note);
        assert_eq!(twice.rights(), changes.rights());
        // The manifest JSON names the list `customConnections`.
        let json = serde_json::to_value(&first).unwrap();
        assert!(json.get("customConnections").is_some() && json.get("connections").is_none());
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_send_to_one_person_carries_their_unsubscribe_link(pool: PgPool) {
    let apps = Arc::new(Apps {
        link: Some(Ok("https://api.example.test/unsubscribe/mun_x".to_owned())),
        ..Apps::default()
    });
    let setup = setup_connected(
        &pool,
        Meter::answering(charged()),
        calls(vec![
            ("gmail", "GMAIL_SEND_EMAIL"),
            ("gmail", "GMAIL_FETCH_EMAILS"),
        ]),
        apps.clone(),
    );
    let worker = connected_worker(&setup).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();

    let answers = run.result.unwrap();
    let body = answers[0]["arguments"]["body"].as_str().unwrap();
    assert!(
        body.contains("unsubscribe: https://api.example.test/unsubscribe/mun_x"),
        "{body}"
    );
    // A read is never footed, and a link is asked for once, for the send.
    assert!(answers[1]["arguments"].get("body").is_none());
    let linked = apps.linked.lock().unwrap();
    assert_eq!(linked.len(), 1);
    assert_eq!(linked[0].1, "lead@example.test");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn no_link_means_nothing_is_sent(pool: PgPool) {
    let apps = Arc::new(Apps {
        link: Some(Err("Nothing was sent: no link".to_owned())),
        ..Apps::default()
    });
    let setup = setup_connected(
        &pool,
        Meter::answering(charged()),
        calls(vec![("gmail", "GMAIL_SEND_EMAIL")]),
        apps.clone(),
    );
    let worker = connected_worker(&setup).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();

    assert_eq!(
        run.result.unwrap()[0],
        json!({"refused": "Nothing was sent: no link"})
    );
    assert!(apps.executed.lock().unwrap().is_empty());
    // The meter's hold is released uncharged and the call is recorded refused.
    assert_eq!(
        *apps.finished.lock().unwrap(),
        vec![("charge-1".to_owned(), false)]
    );
    assert_eq!(recorded_calls(&pool).await[0].3, "refused");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn the_owner_sets_the_send_limit_within_its_range(pool: PgPool) {
    use crate::domain::models::WorkerSendLimit;
    use crate::domain::ports::WorkerService as _;

    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    let worker = connected_worker(&setup).await;
    let entity = || entity_access::domain::models::Entity {
        entity_id: worker.to_string(),
        entity_type: model_entity::EntityType::Worker,
    };
    let owner = || entity_access::domain::models::EntityPermission::AccessLevel {
        access_level: entity_access::domain::models::AccessLevel::Owner,
    };
    let owning = || {
        entity_access::domain::models::EntityAccessReceipt::<
            entity_access::domain::models::OwnerAccessLevel,
        >::try_new_authenticated_user(user("alice"), entity(), owner())
        .unwrap()
    };
    let viewing = || {
        entity_access::domain::models::EntityAccessReceipt::<
            entity_access::domain::models::ViewAccessLevel,
        >::try_new_authenticated_user(user("alice"), entity(), owner())
        .unwrap()
    };

    let limit = |limit| WorkerSendLimit {
        limit,
        default: 100,
        ceiling: 500,
    };
    assert_eq!(
        setup.workers.send_limit(viewing()).await.unwrap(),
        limit(100)
    );
    for refused in [0, -1, 501] {
        assert!(
            matches!(
                setup.workers.set_send_limit(owning(), refused).await,
                Err(WorkerError::Invalid(_))
            ),
            "{refused}"
        );
    }
    assert_eq!(
        setup.workers.set_send_limit(owning(), 250).await.unwrap(),
        limit(250)
    );
    assert_eq!(
        setup.workers.send_limit(viewing()).await.unwrap(),
        limit(250)
    );
}

/// Alice's team worker that sends and replies through Outlook.
async fn outlook_worker(setup: &Setup) -> Uuid {
    setup
        .workers
        .create(
            user("alice"),
            CreateWorker {
                name: "Follow-ups".to_owned(),
                source: "export async function main() { return null; }".to_owned(),
                manifest: WorkerManifest {
                    connections: vec![DeclaredConnection {
                        app: "outlook".to_owned(),
                        actions: vec![
                            "OUTLOOK_SEND_EMAIL".to_owned(),
                            "OUTLOOK_REPLY_EMAIL".to_owned(),
                            "OUTLOOK_FORWARD_MESSAGE".to_owned(),
                        ],
                    }],
                    ..reads_intake()
                },
                sharing: Some(WorkerSharing::Team),
                note: None,
            },
        )
        .await
        .unwrap()
        .id
}

/// A program making Outlook calls with the given arguments, in order.
fn outlook_calls(calls: Vec<(&'static str, Value)>) -> Script {
    Box::new(move |service, program| {
        let calls = calls.clone();
        Box::pin(async move {
            let mut answers = Vec::new();
            for (action, arguments) in calls {
                let answer = service
                    .call_connection(
                        &program.token,
                        program.run_id,
                        ConnectionCall {
                            app: "outlook".to_owned(),
                            action: action.to_owned(),
                            arguments,
                        },
                    )
                    .await;
                answers.push(match answer {
                    Ok(answer) => answer.data,
                    Err(WorkerError::Refused(text)) => json!({"refused": text}),
                    Err(other) => json!({"error": other.to_string()}),
                });
            }
            succeeded(json!(answers))
        })
    })
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn an_outlook_reply_reads_who_it_goes_to_and_carries_their_link(pool: PgPool) {
    let apps = Arc::new(Apps {
        original: Some(json!({"data": {
            "from": {"emailAddress": {"address": "Lead@Example.test"}},
            "replyTo": []
        }})),
        ..Apps::default()
    });
    let setup = setup_connected(
        &pool,
        Meter::answering(charged()),
        outlook_calls(vec![(
            "OUTLOOK_REPLY_EMAIL",
            json!({"message_id": "AAMk1", "comment": "Thanks"}),
        )]),
        apps.clone(),
    );
    let worker = outlook_worker(&setup).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();

    let answers = run.result.unwrap();
    let comment = answers[0]["arguments"]["comment"].as_str().unwrap();
    assert!(comment.starts_with("Thanks"), "{comment}");
    assert!(comment.contains(LINK), "{comment}");
    assert_eq!(
        apps.linked.lock().unwrap()[0].1,
        "lead@example.test".to_owned()
    );
    // The reply's person passed do-not-contact once, as a named recipient.
    assert_eq!(
        *apps.checked.lock().unwrap(),
        vec!["outlook:OUTLOOK_REPLY_EMAIL".to_owned()]
    );
    let executed: Vec<String> = apps
        .executed
        .lock()
        .unwrap()
        .iter()
        .map(|(_, _, action)| action.clone())
        .collect();
    assert_eq!(executed, vec!["OUTLOOK_GET_MESSAGE", "OUTLOOK_REPLY_EMAIL"]);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn an_email_that_cannot_carry_one_persons_link_is_not_sent(pool: PgPool) {
    let apps = Arc::new(Apps::default());
    let setup = setup_connected(
        &pool,
        Meter::answering(charged()),
        outlook_calls(vec![
            // The original cannot be read.
            (
                "OUTLOOK_REPLY_EMAIL",
                json!({"message_id": "gone", "comment": "Hi"}),
            ),
            // A reply with copies reaches more than one person.
            (
                "OUTLOOK_REPLY_EMAIL",
                json!({"message_id": "AAMk1", "comment": "Hi", "cc_emails": ["b@example.test"]}),
            ),
            // Two people.
            (
                "OUTLOOK_SEND_EMAIL",
                json!({"to": "a@example.test, b@example.test", "subject": "s", "body": "b"}),
            ),
            // A send this cannot add a link to.
            (
                "OUTLOOK_FORWARD_MESSAGE",
                json!({"message_id": "AAMk1", "to_recipients": ["a@example.test"]}),
            ),
        ]),
        apps.clone(),
    );
    let worker = outlook_worker(&setup).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();

    let answers = run.result.unwrap();
    for answer in answers.as_array().unwrap() {
        assert!(
            answer["refused"]
                .as_str()
                .unwrap()
                .starts_with("Nothing was sent"),
            "{answer}"
        );
    }
    // Only the read of the original reached the app; nothing was sent, and
    // no slot was taken.
    let executed: Vec<String> = apps
        .executed
        .lock()
        .unwrap()
        .iter()
        .map(|(_, _, action)| action.clone())
        .collect();
    assert_eq!(executed, vec!["OUTLOOK_GET_MESSAGE"]);
    assert!(recorded_calls(&pool).await.is_empty());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_host_without_links_sends_no_email(pool: PgPool) {
    let apps = Arc::new(Apps {
        no_link: true,
        ..Apps::default()
    });
    let setup = setup_connected(
        &pool,
        Meter::answering(charged()),
        calls(vec![
            ("gmail", "GMAIL_SEND_EMAIL"),
            ("gmail", "GMAIL_FETCH_EMAILS"),
        ]),
        apps.clone(),
    );
    let worker = connected_worker(&setup).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();

    let answers = run.result.unwrap();
    assert!(
        answers[0]["refused"]
            .as_str()
            .unwrap()
            .contains("unsubscribe link")
    );
    // Reading mail still works.
    assert_eq!(answers[1]["action"], json!("GMAIL_FETCH_EMAILS"));
}

/// The production gate over the database, holding `blocked` for team A.
async fn real_gate(pool: &PgPool, blocked: &str) -> Arc<dyn ::crm::domain::dnd::OutsideSendGate> {
    use ::crm::domain::dnd::{AddressKind, ContactChannel, DndRepo as _, DndState};
    let repo = ::crm::outbound::dnd::PgDndRepo::new(pool.clone());
    repo.record_import(
        TEAM_A,
        None,
        "test",
        &[(
            AddressKind::Email,
            blocked.to_owned(),
            ContactChannel::Email,
            DndState::Blocked,
        )],
        "test",
    )
    .await
    .unwrap();
    Arc::new(::crm::domain::dnd::DndGate::new(repo))
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn an_outlook_reply_passes_a_team_that_holds_someone_else(pool: PgPool) {
    // The team holds an unrelated address, so the real gate would refuse
    // any send whose recipient it cannot read; the reply's person is read
    // first and checked instead.
    let apps = Arc::new(Apps {
        original: Some(
            json!({"data": {"from": {"emailAddress": {"address": "lead@example.test"}}}}),
        ),
        real_gate: Some(real_gate(&pool, "someone-else@example.test").await),
        ..Apps::default()
    });
    let setup = setup_connected(
        &pool,
        Meter::answering(charged()),
        outlook_calls(vec![(
            "OUTLOOK_REPLY_EMAIL",
            json!({"message_id": "AAMk1", "comment": "Thanks"}),
        )]),
        apps.clone(),
    );
    let worker = outlook_worker(&setup).await;
    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();
    let answers = run.result.unwrap();
    assert!(
        answers[0]["arguments"]["comment"]
            .as_str()
            .unwrap()
            .contains(LINK),
        "{answers}"
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn an_outlook_reply_to_someone_held_is_not_sent(pool: PgPool) {
    let apps = Arc::new(Apps {
        original: Some(
            json!({"data": {"from": {"emailAddress": {"address": "lead@example.test"}}}}),
        ),
        real_gate: Some(real_gate(&pool, "lead@example.test").await),
        ..Apps::default()
    });
    let setup = setup_connected(
        &pool,
        Meter::answering(charged()),
        outlook_calls(vec![(
            "OUTLOOK_REPLY_EMAIL",
            json!({"message_id": "AAMk1", "comment": "Thanks"}),
        )]),
        apps.clone(),
    );
    let worker = outlook_worker(&setup).await;
    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();
    assert!(run.result.unwrap()[0]["refused"].is_string());
    let executed: Vec<String> = apps
        .executed
        .lock()
        .unwrap()
        .iter()
        .map(|(_, _, action)| action.clone())
        .collect();
    assert_eq!(executed, vec!["OUTLOOK_GET_MESSAGE"]);
}
