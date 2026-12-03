//! Run routes. [`worker_runs_router`] is for people (start a run, read the
//! run log) and mounts beside the `/workers` routes.
//! [`worker_run_calls_router`] is for a running program only: it accepts
//! nothing but a worker run token and must be served on the private
//! address the sandbox may reach, never the public one.

use std::sync::Arc;

use axum::extract::{FromRef, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use macro_authorization::{
    CredentialOrigin, MacroAuthorizationExtractor, MacroAuthorizationService,
    MacroAuthorizationState, MacroUserAuthentication, UserOrInternal,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::OpenApi;
use uuid::Uuid;
use workspace_apps::domain::models::{
    AddAppRow, AppRowUpserted, AppRowWritten, AppRows, ReadAppRows, UpdateAppRow, UpsertAppRow,
};

use custom_connections::domain::models::{
    FetchRequest, FetchResponse, SignatureVerdict, VerifySignature,
};

use crm::domain::feed::{ContactUpserted, EntryUpserted, UpsertContact, UpsertEntry};

use super::axum_router::{WorkerErrorResponse, WorkersApiError};
use crate::domain::models::WorkerError;
use crate::domain::run::models::{
    ConnectionAnswer, ConnectionCall, RunAs, RunProgram, RunTrigger, StartRun, WorkerRun,
};
use crate::domain::run::ports::WorkerRunService;

/// Router state for the people-facing run routes.
pub struct WorkerRunsRouterState<Runs, Authorization> {
    runs: Arc<Runs>,
    authorization_state: MacroAuthorizationState<Authorization>,
}

impl<Runs, Authorization> Clone for WorkerRunsRouterState<Runs, Authorization> {
    fn clone(&self) -> Self {
        Self {
            runs: self.runs.clone(),
            authorization_state: self.authorization_state.clone(),
        }
    }
}

impl<Runs, Authorization> WorkerRunsRouterState<Runs, Authorization> {
    /// Router state from the run service and authorization.
    pub fn new(
        runs: Arc<Runs>,
        authorization_state: MacroAuthorizationState<Authorization>,
    ) -> Self {
        Self {
            runs,
            authorization_state,
        }
    }
}

impl<Runs, Authorization> FromRef<WorkerRunsRouterState<Runs, Authorization>>
    for MacroAuthorizationState<Authorization>
{
    fn from_ref(state: &WorkerRunsRouterState<Runs, Authorization>) -> Self {
        state.authorization_state.clone()
    }
}

/// A person running a worker's current version as themselves.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunWorker {
    /// Passed to `main` as `input`; `null` when omitted.
    #[serde(default)]
    #[schema(value_type = Object)]
    pub input: Value,
}

/// Who a run started from this route acts as. A person in their own
/// signed-in session runs a version they allowed; every other credential
/// (an API key, an SDK or MCP token, an agent, an internal service) runs
/// only the exact version the person approved to run on its own.
fn run_as(person: &MacroUserAuthentication) -> RunAs {
    let user = person.macro_user_id.clone();
    if person.origin == CredentialOrigin::Session && person.agent_id.is_none() {
        RunAs::Caller(user)
    } else {
        RunAs::UnattendedCaller(user)
    }
}

/// The program whose credential asks for a run, from its signed claims: an
/// agent's SDK token names its agent, a routine code step's its routine.
/// A person's session, an API key or an integration names neither.
fn asking_program(person: &MacroUserAuthentication) -> RunProgram {
    RunProgram {
        agent: person.agent_id,
        routine_id: person.routine_id,
    }
}

/// Run a worker's current version as the caller and wait for it (at most
/// 30 seconds). A run refused by a limit or the meter answers 201 with
/// status `refused`; a caller who has not allowed the version answers 403,
/// as does a caller not in their own signed-in session (an API token, an
/// agent) when the version was not approved to run on its own.
#[utoipa::path(post, tag = "workers", operation_id = "run_worker", path = "/workers/{id}/runs",
    params(("id" = uuid::Uuid, Path, description = "The worker")),
    request_body = RunWorker,
    responses((status = 201, body = WorkerRun), (status = 401),
        (status = 403, body = WorkerErrorResponse), (status = 404, body = WorkerErrorResponse),
        (status = 500, body = WorkerErrorResponse)))]
pub async fn run_worker_handler<Runs, Authorization>(
    State(state): State<WorkerRunsRouterState<Runs, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Path(id): Path<Uuid>,
    Json(request): Json<RunWorker>,
) -> Result<(StatusCode, Json<WorkerRun>), WorkersApiError>
where
    Runs: WorkerRunService,
    Authorization: MacroAuthorizationService,
{
    let run = state
        .runs
        .run(
            id,
            run_as(&user.authorization.user),
            StartRun {
                input: request.input,
                program: asking_program(&user.authorization.user),
                trigger: RunTrigger::Manual,
                depth: 0,
                version: None,
            },
        )
        .await?;
    Ok((StatusCode::CREATED, Json(run)))
}

/// A worker's runs the caller may read, newest first: their own, or all of
/// them for the team's owners and admins.
#[utoipa::path(get, tag = "workers", operation_id = "list_worker_runs", path = "/workers/{id}/runs",
    params(("id" = uuid::Uuid, Path, description = "The worker")),
    responses((status = 200, body = Vec<WorkerRun>), (status = 401),
        (status = 403, body = WorkerErrorResponse), (status = 404, body = WorkerErrorResponse),
        (status = 500, body = WorkerErrorResponse)))]
pub async fn list_worker_runs_handler<Runs, Authorization>(
    State(state): State<WorkerRunsRouterState<Runs, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<WorkerRun>>, WorkersApiError>
where
    Runs: WorkerRunService,
    Authorization: MacroAuthorizationService,
{
    let viewer = user.authorization.user.macro_user_id.clone();
    Ok(Json(state.runs.runs(id, viewer).await?))
}

/// One run, when the caller may read it.
#[utoipa::path(get, tag = "workers", operation_id = "get_worker_run", path = "/workers/runs/{run_id}",
    params(("run_id" = uuid::Uuid, Path, description = "The run")),
    responses((status = 200, body = WorkerRun), (status = 401),
        (status = 404, body = WorkerErrorResponse), (status = 500, body = WorkerErrorResponse)))]
pub async fn get_worker_run_handler<Runs, Authorization>(
    State(state): State<WorkerRunsRouterState<Runs, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Path(run_id): Path<Uuid>,
) -> Result<Json<WorkerRun>, WorkersApiError>
where
    Runs: WorkerRunService,
    Authorization: MacroAuthorizationService,
{
    let viewer = user.authorization.user.macro_user_id.clone();
    Ok(Json(state.runs.get_run(run_id, viewer).await?))
}

/// The people-facing run routes, mounted at `/workers` beside
/// [`super::axum_router::workers_router`].
pub fn worker_runs_router<Runs, Authorization, RouterState>(
    state: WorkerRunsRouterState<Runs, Authorization>,
) -> Router<RouterState>
where
    Runs: WorkerRunService,
    Authorization: MacroAuthorizationService,
    RouterState: Send + Sync + 'static,
{
    Router::new()
        .route(
            "/{id}/runs",
            get(list_worker_runs_handler::<Runs, Authorization>)
                .post(run_worker_handler::<Runs, Authorization>),
        )
        .route(
            "/runs/{run_id}",
            get(get_worker_run_handler::<Runs, Authorization>),
        )
        .with_state(state)
}

/// The bearer token of a running program's call.
fn bearer(headers: &HeaderMap) -> Result<&str, WorkersApiError> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or(WorkersApiError(WorkerError::Forbidden))
}

async fn read_rows_call<Runs: WorkerRunService>(
    State(runs): State<Arc<Runs>>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<ReadAppRows>,
) -> Result<Json<AppRows>, WorkersApiError> {
    Ok(Json(
        runs.read_rows(bearer(&headers)?, run_id, request).await?,
    ))
}

async fn add_row_call<Runs: WorkerRunService>(
    State(runs): State<Arc<Runs>>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<AddAppRow>,
) -> Result<Json<AppRowWritten>, WorkersApiError> {
    Ok(Json(
        runs.add_row(bearer(&headers)?, run_id, request).await?,
    ))
}

async fn update_row_call<Runs: WorkerRunService>(
    State(runs): State<Arc<Runs>>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<UpdateAppRow>,
) -> Result<Json<AppRowWritten>, WorkersApiError> {
    Ok(Json(
        runs.update_row(bearer(&headers)?, run_id, request).await?,
    ))
}

async fn upsert_row_call<Runs: WorkerRunService>(
    State(runs): State<Arc<Runs>>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<UpsertAppRow>,
) -> Result<Json<AppRowUpserted>, WorkersApiError> {
    Ok(Json(
        runs.upsert_row(bearer(&headers)?, run_id, request).await?,
    ))
}

async fn fetch_call<Runs: WorkerRunService>(
    State(runs): State<Arc<Runs>>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<FetchRequest>,
) -> Result<Json<FetchResponse>, WorkersApiError> {
    Ok(Json(runs.fetch(bearer(&headers)?, run_id, request).await?))
}

async fn verify_signature_call<Runs: WorkerRunService>(
    State(runs): State<Arc<Runs>>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<VerifySignature>,
) -> Result<Json<SignatureVerdict>, WorkersApiError> {
    Ok(Json(
        runs.verify_signature(bearer(&headers)?, run_id, request)
            .await?,
    ))
}

async fn connection_call<Runs: WorkerRunService>(
    State(runs): State<Arc<Runs>>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<ConnectionCall>,
) -> Result<Json<ConnectionAnswer>, WorkersApiError> {
    Ok(Json(
        runs.call_connection(bearer(&headers)?, run_id, request)
            .await?,
    ))
}

async fn upsert_contact_call<Runs: WorkerRunService>(
    State(runs): State<Arc<Runs>>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<UpsertContact>,
) -> Result<Json<ContactUpserted>, WorkersApiError> {
    Ok(Json(
        runs.upsert_contact(bearer(&headers)?, run_id, request)
            .await?,
    ))
}

async fn upsert_entry_call<Runs: WorkerRunService>(
    State(runs): State<Arc<Runs>>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<UpsertEntry>,
) -> Result<Json<EntryUpserted>, WorkersApiError> {
    Ok(Json(
        runs.upsert_entry(bearer(&headers)?, run_id, request)
            .await?,
    ))
}

/// The routes a running program calls, at `/workers/runs/{run_id}/...`.
/// Serve them alone on the private address given to the sandbox.
pub fn worker_run_calls_router<Runs, RouterState>(runs: Arc<Runs>) -> Router<RouterState>
where
    Runs: WorkerRunService,
    RouterState: Send + Sync + 'static,
{
    Router::new()
        .route(
            "/workers/runs/{run_id}/rows/read",
            post(read_rows_call::<Runs>),
        )
        .route(
            "/workers/runs/{run_id}/rows/add",
            post(add_row_call::<Runs>),
        )
        .route(
            "/workers/runs/{run_id}/rows/update",
            post(update_row_call::<Runs>),
        )
        .route(
            "/workers/runs/{run_id}/rows/upsert",
            post(upsert_row_call::<Runs>),
        )
        .route("/workers/runs/{run_id}/fetch", post(fetch_call::<Runs>))
        .route(
            "/workers/runs/{run_id}/signature/verify",
            post(verify_signature_call::<Runs>),
        )
        .route(
            "/workers/runs/{run_id}/connections/call",
            post(connection_call::<Runs>),
        )
        .route(
            "/workers/runs/{run_id}/crm/contacts/upsert",
            post(upsert_contact_call::<Runs>),
        )
        .route(
            "/workers/runs/{run_id}/pipelines/entries/upsert",
            post(upsert_entry_call::<Runs>),
        )
        .with_state(runs)
}

/// The people-facing run endpoints, for the host's OpenAPI document.
#[derive(OpenApi)]
#[openapi(paths(run_worker_handler, list_worker_runs_handler, get_worker_run_handler))]
pub struct WorkerRunsApi;

#[cfg(test)]
mod test;
