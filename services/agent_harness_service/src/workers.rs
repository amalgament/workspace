//! Workers in the harness, only when `WORKERS_ENABLED` is on: the
//! `/workers` and `/custom-connections` routes, the sandbox on slots of its own, the private listener
//! a running program may reach, the Phase 1 credit check, routine runs, and
//! the sweeper. Off, none of it exists: the routes answer 404, nothing
//! listens, and routines that pick a worker are refused.

mod connections;
#[cfg(test)]
mod test;

pub use connections::HostConnections;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use async_trait::async_trait;
use authentication_service_client::AuthServiceClient;
use authentication_service_client::amalgament_credits::PlatformImportCheck;
use axum::Router;
use custom_connections::domain::fetch::{FetchServiceImpl, RepoConnectionTeams};
use custom_connections::domain::ports::{ConnectionFetch, SecretSealer};
use custom_connections::domain::service::ConnectionServiceImpl;
use custom_connections::inbound::axum_router::{
    CustomConnectionsRouterState, custom_connections_router,
};
use custom_connections::outbound::entity_access_roles::EntityAccessTeamRoles;
use custom_connections::outbound::http_transport::ReqwestTransport;
use custom_connections::outbound::pg_connection_repo::PgConnectionRepo;
use macro_authorization::{MacroAuthorizationService, MacroAuthorizationState};
use macro_user_id::user_id::MacroUserIdStr;
use scheduled_action::domain::ports::{RoutineWorkers, WorkerFiring, WorkerRunEnd};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use uuid::Uuid;
use workspace_workers::domain::models::WorkerError;
use workspace_workers::domain::ports::WorkerData;
use workspace_workers::domain::run::models::{
    MeterRefusal, MeterRequest, MeterVerdict, ProgramRun, RunAs, RunProgram, RunStatus, RunTrigger,
    StartRun,
};
use workspace_workers::domain::run::ports::{
    Program, ProgramRunner, WorkerOutsideMeter, WorkerRunMeter, WorkerRunService,
};
use workspace_workers::domain::run::service::WorkerRunServiceImpl;
use workspace_workers::domain::service::WorkerServiceImpl;
use workspace_workers::domain::webhook::ports::WorkerWebhookService;
use workspace_workers::domain::webhook::service::WorkerWebhookServiceImpl;
use workspace_workers::inbound::axum_router::{WorkersRouterState, workers_router};
use workspace_workers::inbound::run_router::{
    WorkerRunsRouterState, worker_run_calls_router, worker_runs_router,
};
use workspace_workers::inbound::webhook_router::{
    WorkerWebhookCallsState, WorkerWebhooksRouterState, worker_webhook_calls_router,
    worker_webhooks_router,
};
use workspace_workers::outbound::pg_run_repo::PgRunRepo;
use workspace_workers::outbound::pg_webhook_repo::PgWebhookRepo;
use workspace_workers::outbound::pg_worker_repo::PgWorkerRepo;
use workspace_workers::outbound::run_tokens::ProcessRunTokens;
use workspace_workers::outbound::sandbox::WorkerSandbox;

/// Worker runs at once on one host, apart from code mode's slots.
const SANDBOX_SLOTS: usize = 4;
/// Worker runs waiting for a slot on one host.
const SANDBOX_QUEUE: usize = 4;
/// Heap of one worker run's process, in MiB.
const SANDBOX_HEAP_MB: u32 = 256;
/// The longest run (a scheduled one).
const LONGEST_RUN: Duration = Duration::from_secs(300);
/// How often abandoned runs are ended, open charges settled and old run
/// contents dropped.
const SWEEP_EVERY: Duration = Duration::from_secs(5 * 60);
/// How often queued webhook runs are looked for: those waiting out a
/// backoff, and those a stopped host took but never finished.
const WEBHOOK_PUMP_EVERY: Duration = Duration::from_secs(15);

/// The Phase 1 meter: no charge, and it records nothing. A worker runs
/// for a person whose linked organization has bought credits (no balance
/// floor; the same rule as an uncharged outside action), asked through the
/// read-only import check, never the AI credit check, whose prepaid answer
/// is about AI. Unlinked people, a host without the platform client and a
/// platform that cannot answer are refused.
///
/// Once worker pricing is on, admission moves to the agent-action check
/// with the run's pending worker units (`workerRuns` / `workerLongRuns`).
pub struct PurchaseCheckMeter {
    client: Option<Arc<AuthServiceClient>>,
}

impl PurchaseCheckMeter {
    /// The meter over the host's platform client, if it has one.
    pub fn new(client: Option<Arc<AuthServiceClient>>) -> Self {
        Self { client }
    }
}

/// The verdict for one purchase answer.
fn verdict(answer: PlatformImportCheck) -> MeterVerdict {
    match answer {
        PlatformImportCheck::Purchased => MeterVerdict::Run { charge: None },
        PlatformImportCheck::NotPurchased => MeterVerdict::Refused(MeterRefusal::NoCredit),
        PlatformImportCheck::NotLinked => MeterVerdict::Refused(MeterRefusal::NotLinked),
    }
}

#[async_trait]
impl WorkerRunMeter for PurchaseCheckMeter {
    async fn admit(&self, request: &MeterRequest) -> Result<MeterVerdict, rootcause::Report> {
        let Some(client) = &self.client else {
            return Ok(MeterVerdict::Refused(MeterRefusal::NotLinked));
        };
        // Listed unlimited staff run as themselves in any workspace (owner
        // decision 2026-11-13): never on the organization's purchase
        // standing, and never charged to it. A check that cannot answer
        // falls through to the purchase check, which charges nothing.
        match client.amalgament_staff_check(request.caller.as_ref()).await {
            Ok(true) => return Ok(MeterVerdict::Run { charge: None }),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(error = ?error, "staff check unavailable; asking the purchase check");
            }
        }
        Ok(
            match client
                .amalgament_import_check(request.caller.as_ref())
                .await
            {
                Ok(answer) => verdict(answer),
                Err(_) => MeterVerdict::Refused(MeterRefusal::Unavailable),
            },
        )
    }

    async fn finish(
        &self,
        _caller: &MacroUserIdStr<'static>,
        _charge: Option<Uuid>,
        _ran: bool,
    ) -> Result<(), rootcause::Report> {
        // Nothing is charged while worker pricing is off. When it turns on,
        // a staff run (admitted with no charge) must stay unbilled.
        Ok(())
    }
}

/// A host without Deno runs no program.
struct NoSandbox;

#[async_trait]
impl ProgramRunner for NoSandbox {
    async fn run(&self, _program: Program, _cancel: CancellationToken) -> ProgramRun {
        ProgramRun {
            started: false,
            status: RunStatus::Failed,
            result: None,
            error: Some("workers cannot run on this server".to_owned()),
            logs: String::new(),
        }
    }
}

/// What the harness needs to start workers.
pub struct WorkersParts<Access, Data> {
    /// The database pool.
    pub pool: sqlx::PgPool,
    /// The Deno binary, when this host runs code.
    pub deno_binary: Option<String>,
    /// Access checks.
    pub access: Arc<Access>,
    /// Row reads and writes, and the manifest check.
    pub data: Data,
    /// The meter.
    pub meter: Arc<dyn WorkerRunMeter>,
    /// Admits each `worker.fetch` as an outside action; without the
    /// platform's, every fetch is refused.
    pub outside: Arc<dyn WorkerOutsideMeter>,
    /// Seals and opens custom connection logins.
    pub sealer: Arc<dyn SecretSealer>,
    /// Seals and opens webhook calls' bodies; without its key the webhook
    /// takes no calls (503).
    pub delivery_sealer: Arc<dyn SecretSealer>,
    /// Connected apps for `worker.connections.call`.
    pub connections: Arc<dyn workspace_workers::domain::run::ports::WorkerConnections>,
    /// The team's CRM for `worker.crm` and `worker.pipeline`, and for the
    /// pipelines a saved manifest names.
    pub crm: Arc<dyn workspace_workers::domain::run::ports::WorkerCrm>,
    /// Custom connections for every member (`CUSTOM_CONNECTIONS_FOR_ALL`):
    /// any member makes one, and the AI lists and calls the confirmed ones.
    pub custom_connections_for_all: bool,
}

type Runs<Access, Data> = WorkerRunServiceImpl<PgWorkerRepo, PgRunRepo, Access, Data>;
type Hooks<Access, Data> =
    WorkerWebhookServiceImpl<PgWorkerRepo, PgWebhookRepo, Access, Runs<Access, Data>>;

/// Running workers: the run service, and what the routes are built from.
pub struct WorkersRuntime<Access, Data> {
    pool: sqlx::PgPool,
    access: Arc<Access>,
    data: Data,
    sealer: Arc<dyn SecretSealer>,
    connection_fetch: Arc<dyn ConnectionFetch>,
    crm: Arc<dyn workspace_workers::domain::run::ports::WorkerCrm>,
    runs: Arc<Runs<Access, Data>>,
    hooks: Arc<Hooks<Access, Data>>,
    custom_connections_for_all: bool,
    _scratch: Option<tempfile::TempDir>,
}

/// The address the run-call routes are served on: loopback only, on a port
/// the system picks, so nothing outside this host can reach it.
fn private_address() -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, 0))
}

/// Start workers: bind the private run-call listener, start the sandbox
/// and the sweeper. Call only when `WORKERS_ENABLED` is on.
pub async fn start<Access, Data>(
    parts: WorkersParts<Access, Data>,
    shutdown: CancellationToken,
    tracker: &TaskTracker,
) -> anyhow::Result<WorkersRuntime<Access, Data>>
where
    Access: entity_access::domain::ports::EntityAccessService
        + entity_access::domain::ports::AccessibleWorkers,
    Data: WorkerData + Clone,
{
    let listener = tokio::net::TcpListener::bind(private_address())
        .await
        .context("failed to bind the worker run listener")?;
    let routes = format!("http://{}", listener.local_addr()?);
    let (runner, scratch): (Arc<dyn ProgramRunner>, _) = match &parts.deno_binary {
        Some(binary) => {
            let scratch = tempfile::tempdir()?;
            let deno = code_execution::outbound::deno::DenoRunner::new(
                PathBuf::from(binary),
                scratch.path().to_owned(),
                SANDBOX_HEAP_MB,
            )
            .await
            .map_err(|error| anyhow::anyhow!("invalid Deno runtime for workers: {error}"))?;
            let executor = code_execution::domain::ExecutionService::new(
                Arc::new(deno),
                code_execution::domain::Limits {
                    max_running: SANDBOX_SLOTS,
                    max_queued: SANDBOX_QUEUE,
                    max_duration: LONGEST_RUN,
                    ..Default::default()
                },
            )?;
            (
                Arc::new(WorkerSandbox::new(executor, routes.clone())),
                Some(scratch),
            )
        }
        None => (Arc::new(NoSandbox), None),
    };
    // The harness makes the outside call; the sandbox network stays
    // loopback only.
    let connection_fetch: Arc<dyn ConnectionFetch> = Arc::new(FetchServiceImpl::new(
        PgConnectionRepo::new(parts.pool.clone()),
        parts.sealer.clone(),
        ReqwestTransport::new().context("failed to build the custom connection client")?,
    ));
    let runs = Arc::new(
        WorkerRunServiceImpl::new(
            PgWorkerRepo::new(parts.pool.clone()),
            PgRunRepo::new(parts.pool.clone()),
            parts.access.clone(),
            parts.data.clone(),
            parts.meter,
            Arc::new(ProcessRunTokens::new()),
            runner,
        )
        .with_connections(parts.connections)
        .with_crm(parts.crm.clone())
        .with_custom_connections(connection_fetch.clone(), parts.outside)
        // A change naming a person waits for that person's approval in the
        // workspace (`crate::outward_holds`), after do-not-contact.
        .with_person_write_holds(Arc::new(crate::outward_holds::WorkerPersonWrites)),
    );
    let hooks = Arc::new(WorkerWebhookServiceImpl::new(
        PgWorkerRepo::new(parts.pool.clone()),
        PgWebhookRepo::new(parts.pool.clone(), parts.delivery_sealer.clone()),
        parts.access.clone(),
        runs.clone(),
    ));
    let private = private_router(runs.clone());
    let stop = shutdown.clone();
    tracker.spawn(async move {
        if let Err(error) = axum::serve(listener, private.into_make_service())
            .with_graceful_shutdown(async move { stop.cancelled().await })
            .await
        {
            tracing::error!(error = ?error, "worker run listener stopped");
        }
    });
    let sweeper = runs.clone();
    let hook_sweeper = hooks.clone();
    let stop = shutdown.clone();
    tracker.spawn(async move {
        let mut every = tokio::time::interval(SWEEP_EVERY);
        loop {
            tokio::select! {
                () = stop.cancelled() => break,
                _ = every.tick() => {
                    if let Err(error) = sweeper.sweep().await {
                        tracing::warn!(error = ?error, "worker sweep failed");
                    }
                    // Webhook call records after DELIVERY_RETENTION (seven days); a body
                    // is already gone once its run read it.
                    if let Err(error) = hook_sweeper.sweep().await {
                        tracing::warn!(error = ?error, "worker webhook sweep failed");
                    }
                }
            }
        }
    });
    // The webhook queue: every queued run is in the database before its
    // sender hears back, so this pump starts what a stopped host left and
    // what waited out a backoff.
    let pump = hooks.clone();
    let stop = shutdown.clone();
    let runs_tracker = tracker.clone();
    tracker.spawn(async move {
        let mut every = tokio::time::interval(WEBHOOK_PUMP_EVERY);
        loop {
            tokio::select! {
                () = stop.cancelled() => break,
                _ = every.tick() => match pump.due().await {
                    Ok(due) => {
                        for leased in due {
                            let hooks = pump.clone();
                            runs_tracker.spawn(async move {
                                if let Err(error) = hooks.run(leased).await {
                                    tracing::warn!(error = ?error, "queued worker webhook run failed");
                                }
                            });
                        }
                    }
                    Err(error) => tracing::warn!(error = ?error, "worker webhook queue failed"),
                },
            }
        }
    });
    tracing::info!(routes = %routes, "worker run listener ready");
    Ok(WorkersRuntime {
        pool: parts.pool,
        access: parts.access,
        data: parts.data,
        sealer: parts.sealer,
        connection_fetch,
        crm: parts.crm,
        runs,
        hooks,
        custom_connections_for_all: parts.custom_connections_for_all,
        _scratch: scratch,
    })
}

impl<Access, Data> WorkersRuntime<Access, Data>
where
    Access: entity_access::domain::ports::EntityAccessService
        + entity_access::domain::ports::AccessibleWorkers,
    Data: WorkerData + Clone,
{
    /// The people-facing `/workers` routes for the public listener.
    pub fn router<Auth: MacroAuthorizationService>(
        &self,
        authorization: MacroAuthorizationState<Auth>,
    ) -> Router {
        public_router(
            self.pool.clone(),
            self.access.clone(),
            self.data.clone(),
            self.runs.clone(),
            self.hooks.clone(),
            authorization,
            self.sealer.clone(),
            self.connection_fetch.clone(),
            self.crm.clone(),
            self.custom_connections_for_all,
        )
    }

    /// The AI's use of the team's custom connections, through the same call
    /// path as `worker.fetch`; `None` unless custom connections are for
    /// every member.
    pub fn connection_use(
        &self,
    ) -> Option<Arc<dyn custom_connections::domain::ai_use::ConnectionUse>> {
        self.custom_connections_for_all.then(|| {
            let uses: Arc<dyn custom_connections::domain::ai_use::ConnectionUse> =
                Arc::new(custom_connections::domain::ai_use::ConnectionUseImpl::new(
                    PgConnectionRepo::new(self.pool.clone()),
                    EntityAccessTeamRoles(self.access.clone()),
                    self.connection_fetch.clone(),
                ));
            uses
        })
    }

    /// The run service, for hosts that hand it to the AI tools.
    pub fn runs(&self) -> Arc<Runs<Access, Data>> {
        self.runs.clone()
    }

    /// Routine runs of workers.
    pub fn routines(&self) -> Arc<dyn RoutineWorkers> {
        Arc::new(RoutineRuns(self.runs.clone()))
    }
}

/// The routes a running program calls, alone.
fn private_router<R: WorkerRunService>(runs: Arc<R>) -> Router {
    worker_run_calls_router(runs)
}

/// The people-facing `/workers` routes, the public webhook call route
/// (`/workers/hooks/{token}`) and `/custom-connections`; never the run-call
/// routes.
fn public_router<Access, Data, Auth, R, H>(
    pool: sqlx::PgPool,
    access: Arc<Access>,
    data: Data,
    runs: Arc<R>,
    hooks: Arc<H>,
    authorization: MacroAuthorizationState<Auth>,
    sealer: Arc<dyn SecretSealer>,
    connection_fetch: Arc<dyn ConnectionFetch>,
    crm: Arc<dyn workspace_workers::domain::run::ports::WorkerCrm>,
    custom_connections_for_all: bool,
) -> Router
where
    Access: entity_access::domain::ports::EntityAccessService
        + entity_access::domain::ports::AccessibleWorkers,
    Data: WorkerData,
    Auth: MacroAuthorizationService,
    R: WorkerRunService,
    H: WorkerWebhookService,
{
    let service = Arc::new(
        WorkerServiceImpl::new(PgWorkerRepo::new(pool.clone()), access.clone(), data)
            .with_connections(Arc::new(RepoConnectionTeams(PgConnectionRepo::new(
                pool.clone(),
            ))))
            .with_crm(crm),
    );
    let connections = Arc::new(
        ConnectionServiceImpl::new(
            PgConnectionRepo::new(pool),
            EntityAccessTeamRoles(access.clone()),
            sealer,
        )
        .with_fetch(connection_fetch)
        .with_members_creating(custom_connections_for_all),
    );
    Router::new()
        .nest(
            "/workers",
            workers_router(WorkersRouterState::new(
                service,
                access,
                authorization.clone(),
            ))
            .merge(worker_runs_router(WorkerRunsRouterState::new(
                runs.clone(),
                authorization.clone(),
            )))
            .merge(worker_webhooks_router(WorkerWebhooksRouterState::new(
                hooks.clone(),
                authorization.clone(),
            )))
            .merge(worker_webhook_calls_router(WorkerWebhookCallsState::new(
                hooks,
            ))),
        )
        .nest(
            "/custom-connections",
            custom_connections_router(CustomConnectionsRouterState::new(
                connections,
                authorization,
            )),
        )
}

/// Routines' worker runs: as the routine's owner, on the version they
/// approved, under the long profile.
struct RoutineRuns<R>(Arc<R>);

/// A refusal the routine shows its owner; anything else is a failure.
fn routine_error(error: WorkerError) -> anyhow::Result<WorkerRunEnd> {
    match error {
        WorkerError::Access(_) | WorkerError::Internal(_) => {
            Err(anyhow::anyhow!("worker run failed: {error}"))
        }
        refused => Ok(WorkerRunEnd::NotCompleted(refused.to_string())),
    }
}

impl<R: WorkerRunService> RoutineWorkers for RoutineRuns<R> {
    fn validate<'a>(
        &'a self,
        owner: &'a MacroUserIdStr<'static>,
        worker: Uuid,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            self.0
                .check_routine(worker, owner)
                .await
                .map_err(|error| anyhow::anyhow!("{error}"))
        })
    }

    fn run<'a>(
        &'a self,
        owner: &'a MacroUserIdStr<'static>,
        routine_id: Uuid,
        worker: Uuid,
        input: serde_json::Value,
        firing: WorkerFiring,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<WorkerRunEnd>> + Send + 'a>> {
        Box::pin(async move {
            // The owner pressing Run on the routine is present: an
            // attended run, refused rather than skipped.
            let trigger = match firing {
                WorkerFiring::Scheduled { .. } => RunTrigger::Schedule,
                WorkerFiring::Event { .. } => RunTrigger::Event,
                WorkerFiring::Manual { .. } => RunTrigger::Manual,
            };
            let run = match self
                .0
                .run(
                    worker,
                    RunAs::RoutineOwner {
                        owner: owner.clone(),
                        routine_id,
                        firing: firing.key(),
                    },
                    StartRun {
                        input,
                        // The routine is the run's own (`RunAs::RoutineOwner`).
                        program: RunProgram::default(),
                        trigger,
                        depth: 0,
                        version: None,
                    },
                )
                .await
            {
                Ok(run) => run,
                Err(error) => return routine_error(error),
            };
            Ok(match run.status {
                RunStatus::Succeeded => WorkerRunEnd::Succeeded,
                // Nothing ran, for a passing reason: the routine tries again.
                RunStatus::Busy => WorkerRunEnd::Busy(
                    run.error
                        .unwrap_or_else(|| "the worker could not start yet".to_owned()),
                ),
                status => WorkerRunEnd::NotCompleted(
                    run.error
                        .unwrap_or_else(|| format!("the worker run ended {}", status.as_ref())),
                ),
            })
        })
    }
}
