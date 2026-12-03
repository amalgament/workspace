//! Axum router for `/workers`. Handlers take the receipt their extractor
//! minted at the level the use case needs; the service decides the rest.

use std::sync::Arc;

use axum::extract::{FromRef, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use entity_access::domain::models::{EditAccessLevel, OwnerAccessLevel, ViewAccessLevel};
use entity_access::domain::ports::EntityAccessService;
use entity_access::inbound::axum_extractors::WorkerAccessLevelExtractor;
use macro_authorization::{
    CredentialOrigin, MacroAuthorizationExtractor, MacroAuthorizationService,
    MacroAuthorizationState, UserOrInternal,
};
use serde::Serialize;
use utoipa::OpenApi;

use crate::domain::models::{
    ConsentToWorker, CreateWorker, RestoreWorker, SetWorkerSendLimit, UpdateWorker, WorkerControls,
    WorkerDetail, WorkerError, WorkerSendLimit, WorkerSummary, WorkerVersionDetail,
    WorkerVersionSummary,
};
use crate::domain::ports::WorkerService;

/// Router state for the workers endpoints.
pub struct WorkersRouterState<Service, EntityAccess, Authorization> {
    service: Arc<Service>,
    entity_access_service: Arc<EntityAccess>,
    authorization_state: MacroAuthorizationState<Authorization>,
}

impl<Service, EntityAccess, Authorization> Clone
    for WorkersRouterState<Service, EntityAccess, Authorization>
{
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            entity_access_service: self.entity_access_service.clone(),
            authorization_state: self.authorization_state.clone(),
        }
    }
}

impl<Service, EntityAccess, Authorization>
    WorkersRouterState<Service, EntityAccess, Authorization>
{
    /// Router state from the workers service, entity access and
    /// authorization.
    pub fn new(
        service: Arc<Service>,
        entity_access_service: Arc<EntityAccess>,
        authorization_state: MacroAuthorizationState<Authorization>,
    ) -> Self {
        Self {
            service,
            entity_access_service,
            authorization_state,
        }
    }
}

impl<Service, EntityAccess, Authorization>
    FromRef<WorkersRouterState<Service, EntityAccess, Authorization>> for Arc<EntityAccess>
{
    fn from_ref(state: &WorkersRouterState<Service, EntityAccess, Authorization>) -> Self {
        state.entity_access_service.clone()
    }
}

impl<Service, EntityAccess, Authorization>
    FromRef<WorkersRouterState<Service, EntityAccess, Authorization>>
    for MacroAuthorizationState<Authorization>
{
    fn from_ref(state: &WorkersRouterState<Service, EntityAccess, Authorization>) -> Self {
        state.authorization_state.clone()
    }
}

/// A closed set of worker failure codes.
#[derive(Debug, Clone, Copy, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkerErrorCode {
    /// The worker or version does not exist.
    NotFound,
    /// The caller lacks the access the request needs.
    Forbidden,
    /// The worker belongs to another team.
    OtherTeam,
    /// The team stopped its workers.
    Paused,
    /// The edit was made from a version that is no longer current.
    Stale,
    /// The call is outside the manifest, or the person has not allowed or
    /// approved the version.
    Undeclared,
    /// A limit refused the run.
    Refused,
    /// An outside API call through a custom connection failed.
    Upstream,
    /// The request is malformed.
    Invalid,
    /// Something failed on the server.
    Internal,
}

/// The body of a refused or failed worker request.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkerErrorResponse {
    /// What went wrong.
    pub code: WorkerErrorCode,
    /// A message safe to show.
    pub message: String,
}

/// A worker request's failure as an HTTP response.
#[derive(Debug)]
pub struct WorkersApiError(pub WorkerError);

impl From<WorkerError> for WorkersApiError {
    fn from(error: WorkerError) -> Self {
        Self(error)
    }
}

impl IntoResponse for WorkersApiError {
    fn into_response(self) -> Response {
        let (status, code) = match &self.0 {
            WorkerError::NotFound | WorkerError::VersionNotFound(_) => {
                (StatusCode::NOT_FOUND, WorkerErrorCode::NotFound)
            }
            WorkerError::Forbidden | WorkerError::SupportSeat => {
                (StatusCode::FORBIDDEN, WorkerErrorCode::Forbidden)
            }
            WorkerError::OtherTeam => (StatusCode::FORBIDDEN, WorkerErrorCode::OtherTeam),
            WorkerError::Paused => (StatusCode::FORBIDDEN, WorkerErrorCode::Paused),
            WorkerError::Undeclared(_) => (StatusCode::FORBIDDEN, WorkerErrorCode::Undeclared),
            WorkerError::Refused(_) => (StatusCode::TOO_MANY_REQUESTS, WorkerErrorCode::Refused),
            WorkerError::Upstream(_) => (StatusCode::BAD_GATEWAY, WorkerErrorCode::Upstream),
            WorkerError::Stale { .. } => (StatusCode::CONFLICT, WorkerErrorCode::Stale),
            WorkerError::NoTeam | WorkerError::Invalid(_) => {
                (StatusCode::BAD_REQUEST, WorkerErrorCode::Invalid)
            }
            WorkerError::Access(_) | WorkerError::Internal(_) => {
                tracing::error!(error = ?self.0, "worker request failed");
                (StatusCode::INTERNAL_SERVER_ERROR, WorkerErrorCode::Internal)
            }
        };
        let message = match code {
            WorkerErrorCode::Internal => "internal server error".to_owned(),
            _ => self.0.to_string(),
        };
        (status, Json(WorkerErrorResponse { code, message })).into_response()
    }
}

type Viewing<A, Auth> = WorkerAccessLevelExtractor<ViewAccessLevel, A, Auth>;
type Editing<A, Auth> = WorkerAccessLevelExtractor<EditAccessLevel, A, Auth>;
type Owning<A, Auth> = WorkerAccessLevelExtractor<OwnerAccessLevel, A, Auth>;

/// Create a private or team worker owned by the caller, on the caller's
/// team.
#[utoipa::path(post, tag = "workers", operation_id = "create_worker", path = "/workers",
    request_body = CreateWorker,
    responses((status = 201, body = WorkerDetail), (status = 400, body = WorkerErrorResponse),
        (status = 401), (status = 500, body = WorkerErrorResponse)))]
pub async fn create_worker_handler<Service, EntityAccess, Authorization>(
    State(state): State<WorkersRouterState<Service, EntityAccess, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Json(request): Json<CreateWorker>,
) -> Result<(StatusCode, Json<WorkerDetail>), WorkersApiError>
where
    Service: WorkerService,
    Authorization: MacroAuthorizationService,
{
    let creator = user.authorization.user.macro_user_id.clone();
    let created = state.service.create(creator, request).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// The workers the caller can open on their team, most recently changed
/// first.
#[utoipa::path(get, tag = "workers", operation_id = "list_workers", path = "/workers",
    responses((status = 200, body = Vec<WorkerSummary>), (status = 401),
        (status = 500, body = WorkerErrorResponse)))]
pub async fn list_workers_handler<Service, EntityAccess, Authorization>(
    State(state): State<WorkersRouterState<Service, EntityAccess, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
) -> Result<Json<Vec<WorkerSummary>>, WorkersApiError>
where
    Service: WorkerService,
    Authorization: MacroAuthorizationService,
{
    let viewer = user.authorization.user.macro_user_id.clone();
    Ok(Json(state.service.list(viewer).await?))
}

/// Open a worker at its current version.
#[utoipa::path(get, tag = "workers", operation_id = "get_worker", path = "/workers/{id}",
    params(("id" = uuid::Uuid, Path, description = "The worker")),
    responses((status = 200, body = WorkerDetail), (status = 401),
        (status = 403, body = WorkerErrorResponse), (status = 404, body = WorkerErrorResponse),
        (status = 500, body = WorkerErrorResponse)))]
pub async fn get_worker_handler<Service, EntityAccess, Authorization>(
    State(state): State<WorkersRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
) -> Result<Json<WorkerDetail>, WorkersApiError>
where
    Service: WorkerService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(state.service.get(access.entity_access_receipt).await?))
}

/// Rename a worker or save a new version of its code (edit), or change its
/// sharing (owner).
#[utoipa::path(patch, tag = "workers", operation_id = "update_worker", path = "/workers/{id}",
    params(("id" = uuid::Uuid, Path, description = "The worker")),
    request_body = UpdateWorker,
    responses((status = 200, body = WorkerDetail), (status = 400, body = WorkerErrorResponse),
        (status = 401), (status = 403, body = WorkerErrorResponse),
        (status = 404, body = WorkerErrorResponse), (status = 409, body = WorkerErrorResponse),
        (status = 500, body = WorkerErrorResponse)))]
pub async fn update_worker_handler<Service, EntityAccess, Authorization>(
    State(state): State<WorkersRouterState<Service, EntityAccess, Authorization>>,
    access: Editing<EntityAccess, Authorization>,
    Json(request): Json<UpdateWorker>,
) -> Result<Json<WorkerDetail>, WorkersApiError>
where
    Service: WorkerService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state
            .service
            .update(access.entity_access_receipt, request)
            .await?,
    ))
}

/// Delete a worker (owner only).
#[utoipa::path(delete, tag = "workers", operation_id = "delete_worker", path = "/workers/{id}",
    params(("id" = uuid::Uuid, Path, description = "The worker")),
    responses((status = 204), (status = 401), (status = 403, body = WorkerErrorResponse),
        (status = 404, body = WorkerErrorResponse), (status = 500, body = WorkerErrorResponse)))]
pub async fn delete_worker_handler<Service, EntityAccess, Authorization>(
    State(state): State<WorkersRouterState<Service, EntityAccess, Authorization>>,
    access: Owning<EntityAccess, Authorization>,
) -> Result<StatusCode, WorkersApiError>
where
    Service: WorkerService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    state.service.delete(access.entity_access_receipt).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A worker's version history, newest first.
#[utoipa::path(get, tag = "workers", operation_id = "list_worker_versions", path = "/workers/{id}/versions",
    params(("id" = uuid::Uuid, Path, description = "The worker")),
    responses((status = 200, body = Vec<WorkerVersionSummary>), (status = 401),
        (status = 403, body = WorkerErrorResponse), (status = 404, body = WorkerErrorResponse),
        (status = 500, body = WorkerErrorResponse)))]
pub async fn list_worker_versions_handler<Service, EntityAccess, Authorization>(
    State(state): State<WorkersRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
) -> Result<Json<Vec<WorkerVersionSummary>>, WorkersApiError>
where
    Service: WorkerService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state.service.versions(access.entity_access_receipt).await?,
    ))
}

/// The path of one version of a worker.
#[derive(Debug, serde::Deserialize)]
pub struct VersionParams {
    /// The version.
    pub version: i32,
}

/// One version of a worker with its code, such as the one a run used.
#[utoipa::path(get, tag = "workers", operation_id = "get_worker_version", path = "/workers/{id}/versions/{version}",
    params(("id" = uuid::Uuid, Path, description = "The worker"),
        ("version" = i32, Path, description = "The version")),
    responses((status = 200, body = WorkerVersionDetail), (status = 401),
        (status = 403, body = WorkerErrorResponse), (status = 404, body = WorkerErrorResponse),
        (status = 500, body = WorkerErrorResponse)))]
pub async fn get_worker_version_handler<Service, EntityAccess, Authorization>(
    State(state): State<WorkersRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
    Path(params): Path<VersionParams>,
) -> Result<Json<WorkerVersionDetail>, WorkersApiError>
where
    Service: WorkerService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state
            .service
            .version(access.entity_access_receipt, params.version)
            .await?,
    ))
}

/// Bring back an earlier version of a worker, saved as a new one.
#[utoipa::path(post, tag = "workers", operation_id = "restore_worker_version", path = "/workers/{id}/restore",
    params(("id" = uuid::Uuid, Path, description = "The worker")),
    request_body = RestoreWorker,
    responses((status = 200, body = WorkerDetail), (status = 401),
        (status = 403, body = WorkerErrorResponse), (status = 404, body = WorkerErrorResponse),
        (status = 409, body = WorkerErrorResponse), (status = 500, body = WorkerErrorResponse)))]
pub async fn restore_worker_handler<Service, EntityAccess, Authorization>(
    State(state): State<WorkersRouterState<Service, EntityAccess, Authorization>>,
    access: Editing<EntityAccess, Authorization>,
    Json(request): Json<RestoreWorker>,
) -> Result<Json<WorkerDetail>, WorkersApiError>
where
    Service: WorkerService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state
            .service
            .restore(access.entity_access_receipt, request.version)
            .await?,
    ))
}

/// Allow the worker's current version to reach what its manifest declares
/// when the caller runs it, and optionally approve that exact version to
/// run unattended (schedules and events) as the caller. Only a person's
/// own session reaches this; the AI tools never call it.
#[utoipa::path(post, tag = "workers", operation_id = "consent_to_worker", path = "/workers/{id}/consent",
    params(("id" = uuid::Uuid, Path, description = "The worker")),
    request_body = ConsentToWorker,
    responses((status = 200, body = WorkerDetail), (status = 401),
        (status = 403, body = WorkerErrorResponse), (status = 404, body = WorkerErrorResponse),
        (status = 409, body = WorkerErrorResponse), (status = 500, body = WorkerErrorResponse)))]
pub async fn consent_to_worker_handler<Service, EntityAccess, Authorization>(
    State(state): State<WorkersRouterState<Service, EntityAccess, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    access: Viewing<EntityAccess, Authorization>,
    Json(request): Json<ConsentToWorker>,
) -> Result<Json<WorkerDetail>, WorkersApiError>
where
    Service: WorkerService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    // Only the person, signed in themselves, allows or approves: never an
    // API token, an agent, the AI's tools or an automation acting for them.
    let person = &user.authorization.user;
    if person.origin != CredentialOrigin::Session || person.agent_id.is_some() {
        return Err(WorkersApiError(WorkerError::Forbidden));
    }
    Ok(Json(
        state
            .service
            .consent(
                access.entity_access_receipt,
                request.version,
                request.unattended,
            )
            .await?,
    ))
}

/// How many emails and messages the worker may send per UTC day.
#[utoipa::path(get, tag = "workers", operation_id = "get_worker_send_limit", path = "/workers/{id}/send-limit",
    params(("id" = uuid::Uuid, Path, description = "The worker")),
    responses((status = 200, body = WorkerSendLimit), (status = 401),
        (status = 403, body = WorkerErrorResponse), (status = 404, body = WorkerErrorResponse),
        (status = 500, body = WorkerErrorResponse)))]
pub async fn get_worker_send_limit_handler<Service, EntityAccess, Authorization>(
    State(state): State<WorkersRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
) -> Result<Json<WorkerSendLimit>, WorkersApiError>
where
    Service: WorkerService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state
            .service
            .send_limit(access.entity_access_receipt)
            .await?,
    ))
}

/// Set how many emails and messages the worker may send per UTC day (the
/// owner, signed in themselves; never an agent, token or automation).
#[utoipa::path(put, tag = "workers", operation_id = "set_worker_send_limit", path = "/workers/{id}/send-limit",
    params(("id" = uuid::Uuid, Path, description = "The worker")),
    request_body = SetWorkerSendLimit,
    responses((status = 200, body = WorkerSendLimit), (status = 400, body = WorkerErrorResponse),
        (status = 401), (status = 403, body = WorkerErrorResponse),
        (status = 404, body = WorkerErrorResponse), (status = 500, body = WorkerErrorResponse)))]
pub async fn set_worker_send_limit_handler<Service, EntityAccess, Authorization>(
    State(state): State<WorkersRouterState<Service, EntityAccess, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    access: Owning<EntityAccess, Authorization>,
    Json(request): Json<SetWorkerSendLimit>,
) -> Result<Json<WorkerSendLimit>, WorkersApiError>
where
    Service: WorkerService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    let person = &user.authorization.user;
    if person.origin != CredentialOrigin::Session || person.agent_id.is_some() {
        return Err(WorkersApiError(WorkerError::Forbidden));
    }
    Ok(Json(
        state
            .service
            .set_send_limit(access.entity_access_receipt, request.limit)
            .await?,
    ))
}

/// The caller's team's worker switch.
#[utoipa::path(get, tag = "workers", operation_id = "get_worker_controls", path = "/workers/controls",
    responses((status = 200, body = WorkerControls), (status = 400, body = WorkerErrorResponse),
        (status = 401), (status = 500, body = WorkerErrorResponse)))]
pub async fn get_worker_controls_handler<Service, EntityAccess, Authorization>(
    State(state): State<WorkersRouterState<Service, EntityAccess, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
) -> Result<Json<WorkerControls>, WorkersApiError>
where
    Service: WorkerService,
    Authorization: MacroAuthorizationService,
{
    let user = user.authorization.user.macro_user_id.clone();
    Ok(Json(state.service.controls(user).await?))
}

/// Stop or restart every worker of the caller's team (team owners and
/// admins). Stopping refuses new runs and cuts running ones off from the
/// workspace at once.
#[utoipa::path(put, tag = "workers", operation_id = "set_worker_controls", path = "/workers/controls",
    request_body = WorkerControls,
    responses((status = 200, body = WorkerControls), (status = 400, body = WorkerErrorResponse),
        (status = 401), (status = 403, body = WorkerErrorResponse),
        (status = 500, body = WorkerErrorResponse)))]
pub async fn set_worker_controls_handler<Service, EntityAccess, Authorization>(
    State(state): State<WorkersRouterState<Service, EntityAccess, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Json(request): Json<WorkerControls>,
) -> Result<Json<WorkerControls>, WorkersApiError>
where
    Service: WorkerService,
    Authorization: MacroAuthorizationService,
{
    let user = user.authorization.user.macro_user_id.clone();
    Ok(Json(state.service.set_controls(user, request).await?))
}

/// Build the workers router, mounted at `/workers`.
pub fn workers_router<Service, EntityAccess, Authorization, RouterState>(
    state: WorkersRouterState<Service, EntityAccess, Authorization>,
) -> Router<RouterState>
where
    Service: WorkerService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
    RouterState: Send + Sync + 'static,
{
    Router::new()
        .route(
            "/",
            get(list_workers_handler::<Service, EntityAccess, Authorization>)
                .post(create_worker_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/controls",
            get(get_worker_controls_handler::<Service, EntityAccess, Authorization>)
                .put(set_worker_controls_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}",
            get(get_worker_handler::<Service, EntityAccess, Authorization>)
                .patch(update_worker_handler::<Service, EntityAccess, Authorization>)
                .delete(delete_worker_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/versions",
            get(list_worker_versions_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/versions/{version}",
            get(get_worker_version_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/restore",
            post(restore_worker_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/consent",
            post(consent_to_worker_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/send-limit",
            get(get_worker_send_limit_handler::<Service, EntityAccess, Authorization>)
                .put(set_worker_send_limit_handler::<Service, EntityAccess, Authorization>),
        )
        .with_state(state)
}

/// The workers endpoints and their schemas, for the host's OpenAPI document.
#[derive(OpenApi)]
#[openapi(paths(
    create_worker_handler,
    list_workers_handler,
    get_worker_handler,
    update_worker_handler,
    delete_worker_handler,
    list_worker_versions_handler,
    get_worker_version_handler,
    restore_worker_handler,
    consent_to_worker_handler,
    get_worker_send_limit_handler,
    set_worker_send_limit_handler,
    get_worker_controls_handler,
    set_worker_controls_handler,
))]
pub struct WorkersApi;
