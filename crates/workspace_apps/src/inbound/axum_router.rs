//! Axum router for `/apps`. Handlers take the receipt their extractor minted
//! at the level the use case needs; the service decides the rest.

#[cfg(test)]
mod test;

use std::sync::Arc;

use axum::extract::{FromRef, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use entity_access::domain::models::{EditAccessLevel, OwnerAccessLevel, ViewAccessLevel};
use entity_access::domain::ports::EntityAccessService;
use entity_access::inbound::axum_extractors::AppAccessLevelExtractor;
use macro_authorization::{
    MacroAuthorizationExtractor, MacroAuthorizationService, MacroAuthorizationState, UserOrInternal,
};
use serde::{Deserialize, Serialize};
use utoipa::OpenApi;
use workspace_query::QueryResult;

use crate::domain::models::{
    AddAppRow, AppActionRun, AppActions, AppBridgeCapability, AppDetail, AppViewer, AppError, AppRowWritten, AppRows, AppSummary,
    AppVersionSummary, ApproveDataShare, ConsentToApp, CreateApp, ReadAppRows, RestoreApp,
    RunAppAction, SharedDatabase, UpdateApp, UpdateAppRow,
};
use crate::domain::ports::AppService;

/// Router state for the apps endpoints.
pub struct AppsRouterState<Service, EntityAccess, Authorization> {
    service: Arc<Service>,
    entity_access_service: Arc<EntityAccess>,
    authorization_state: MacroAuthorizationState<Authorization>,
}

impl<Service, EntityAccess, Authorization> Clone
    for AppsRouterState<Service, EntityAccess, Authorization>
{
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            entity_access_service: self.entity_access_service.clone(),
            authorization_state: self.authorization_state.clone(),
        }
    }
}

impl<Service, EntityAccess, Authorization> AppsRouterState<Service, EntityAccess, Authorization> {
    /// Router state from the apps service, entity access and authorization.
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
    FromRef<AppsRouterState<Service, EntityAccess, Authorization>> for Arc<EntityAccess>
{
    fn from_ref(state: &AppsRouterState<Service, EntityAccess, Authorization>) -> Self {
        state.entity_access_service.clone()
    }
}

impl<Service, EntityAccess, Authorization>
    FromRef<AppsRouterState<Service, EntityAccess, Authorization>>
    for MacroAuthorizationState<Authorization>
{
    fn from_ref(state: &AppsRouterState<Service, EntityAccess, Authorization>) -> Self {
        state.authorization_state.clone()
    }
}

/// A closed set of app failure codes.
#[derive(Debug, Clone, Copy, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AppErrorCode {
    /// The app, version or query does not exist.
    NotFound,
    /// The caller lacks the access the request needs.
    Forbidden,
    /// The app belongs to another team.
    OtherTeam,
    /// The edit was made from a version that is no longer current.
    Stale,
    /// The call is outside the app's manifest, or the viewer has not
    /// allowed it yet.
    Undeclared,
    /// The viewer ran this app's queries too often.
    RateLimited,
    /// The version uses a database the caller cannot open; `database`
    /// names it when the version stored its name.
    DataUnavailable,
    /// The request is malformed.
    Invalid,
    /// Something failed on the server.
    Internal,
}

/// The body of a refused or failed app request.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppErrorResponse {
    /// What went wrong.
    pub code: AppErrorCode,
    /// A message safe to show.
    pub message: String,
    /// For `data_unavailable`: the database's name, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
}

/// An app request's failure as an HTTP response.
#[derive(Debug)]
pub struct AppsApiError(pub AppError);

impl From<AppError> for AppsApiError {
    fn from(error: AppError) -> Self {
        Self(error)
    }
}

impl IntoResponse for AppsApiError {
    fn into_response(self) -> Response {
        let (status, code) = match &self.0 {
            AppError::NotFound
            | AppError::VersionNotFound(_)
            | AppError::QueryNotFound(_)
            | AppError::ActionNotFound(_) => {
                (StatusCode::NOT_FOUND, AppErrorCode::NotFound)
            }
            AppError::Forbidden => (StatusCode::FORBIDDEN, AppErrorCode::Forbidden),
            AppError::OtherTeam => (StatusCode::FORBIDDEN, AppErrorCode::OtherTeam),
            AppError::Undeclared(_) => (StatusCode::FORBIDDEN, AppErrorCode::Undeclared),
            AppError::Stale { .. } => (StatusCode::CONFLICT, AppErrorCode::Stale),
            AppError::RateLimited => (StatusCode::TOO_MANY_REQUESTS, AppErrorCode::RateLimited),
            AppError::DataUnavailable { .. } => {
                (StatusCode::FORBIDDEN, AppErrorCode::DataUnavailable)
            }
            AppError::NoTeam | AppError::Invalid(_) | AppError::InvalidQuery { .. } => {
                (StatusCode::BAD_REQUEST, AppErrorCode::Invalid)
            }
            AppError::Access(_) | AppError::Internal(_) => {
                tracing::error!(error = ?self.0, "app request failed");
                (StatusCode::INTERNAL_SERVER_ERROR, AppErrorCode::Internal)
            }
        };
        let message = match code {
            AppErrorCode::Internal => "internal server error".to_owned(),
            _ => self.0.to_string(),
        };
        let database = match &self.0 {
            AppError::DataUnavailable { name, .. } if !name.is_empty() => Some(name.clone()),
            _ => None,
        };
        (
            status,
            Json(AppErrorResponse {
                code,
                message,
                database,
            }),
        )
            .into_response()
    }
}

/// What a row write whose body does not parse is told, before the detail.
const ROW_NOT_SAVED: &str = "The row was not saved";

/// A row write's JSON body. A body that does not fit (a cell of the wrong
/// shape, a missing field) is refused as `invalid` with what was wrong
/// with it, so the app and the person see the reason, not a bare status.
/// The text names only parts of the request the app itself sent.
pub struct RowBody<Request>(pub Request);

impl<State, Request> axum::extract::FromRequest<State> for RowBody<Request>
where
    State: Send + Sync,
    Request: serde::de::DeserializeOwned,
{
    type Rejection = AppsApiError;

    async fn from_request(
        request: axum::extract::Request,
        state: &State,
    ) -> Result<Self, Self::Rejection> {
        use axum::extract::rejection::JsonRejection;
        match Json::<Request>::from_request(request, state).await {
            Ok(Json(body)) => Ok(Self(body)),
            Err(JsonRejection::JsonDataError(error)) => {
                // serde's own words for the field and what it expected.
                let detail = std::error::Error::source(&error)
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "a field has the wrong shape".to_owned());
                // Where in the JSON text it stopped means nothing to a person.
                let detail = match detail.rfind(" at line ") {
                    Some(position) => detail[..position].to_owned(),
                    None => detail,
                };
                Err(AppsApiError(AppError::Invalid(format!(
                    "{ROW_NOT_SAVED}: {detail}"
                ))))
            }
            Err(_) => Err(AppsApiError(AppError::Invalid(format!(
                "{ROW_NOT_SAVED}: the request was not valid JSON"
            )))),
        }
    }
}

type Viewing<A, Auth> = AppAccessLevelExtractor<ViewAccessLevel, A, Auth>;
type Editing<A, Auth> = AppAccessLevelExtractor<EditAccessLevel, A, Auth>;
type Owning<A, Auth> = AppAccessLevelExtractor<OwnerAccessLevel, A, Auth>;

/// Path of one named query of an app.
#[derive(Debug, Deserialize)]
pub struct QueryPath {
    /// The app.
    pub id: String,
    /// The query's name.
    pub name: String,
}

/// Create a private or team app owned by the caller, on the caller's team.
#[utoipa::path(post, tag = "apps", operation_id = "create_app", path = "/apps",
    request_body = CreateApp,
    responses((status = 201, body = AppDetail), (status = 400, body = AppErrorResponse),
        (status = 401), (status = 500, body = AppErrorResponse)))]
pub async fn create_app_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Json(request): Json<CreateApp>,
) -> Result<(StatusCode, Json<AppDetail>), AppsApiError>
where
    Service: AppService,
    Authorization: MacroAuthorizationService,
{
    let creator = user.authorization.user.macro_user_id.clone();
    let created = state.service.create(creator, request).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// Create the built-in client intake example for the caller.
#[utoipa::path(post, tag = "apps", operation_id = "create_example_app", path = "/apps/examples/intake-board",
    responses((status = 201, body = AppDetail), (status = 401),
        (status = 500, body = AppErrorResponse)))]
pub async fn create_example_app_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
) -> Result<(StatusCode, Json<AppDetail>), AppsApiError>
where
    Service: AppService,
    Authorization: MacroAuthorizationService,
{
    let creator = user.authorization.user.macro_user_id.clone();
    let created = state
        .service
        .create(creator, crate::example::intake_board())
        .await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// The apps the caller can open on their team, most recently changed first.
#[utoipa::path(get, tag = "apps", operation_id = "list_apps", path = "/apps",
    responses((status = 200, body = Vec<AppSummary>), (status = 401),
        (status = 500, body = AppErrorResponse)))]
pub async fn list_apps_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
) -> Result<Json<Vec<AppSummary>>, AppsApiError>
where
    Service: AppService,
    Authorization: MacroAuthorizationService,
{
    let viewer = user.authorization.user.macro_user_id.clone();
    Ok(Json(state.service.list(viewer).await?))
}

/// Open an app at its current version.
#[utoipa::path(get, tag = "apps", operation_id = "get_app", path = "/apps/{id}",
    params(("id" = uuid::Uuid, Path, description = "The app")),
    responses((status = 200, body = AppDetail), (status = 401),
        (status = 403, body = AppErrorResponse), (status = 404, body = AppErrorResponse),
        (status = 500, body = AppErrorResponse)))]
pub async fn get_app_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
) -> Result<Json<AppDetail>, AppsApiError>
where
    Service: AppService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(state.service.get(access.entity_access_receipt).await?))
}

/// Rename an app or save a new version of its code (edit), or change its
/// sharing (owner).
#[utoipa::path(patch, tag = "apps", operation_id = "update_app", path = "/apps/{id}",
    params(("id" = uuid::Uuid, Path, description = "The app")),
    request_body = UpdateApp,
    responses((status = 200, body = AppDetail), (status = 400, body = AppErrorResponse),
        (status = 401), (status = 403, body = AppErrorResponse),
        (status = 404, body = AppErrorResponse), (status = 409, body = AppErrorResponse),
        (status = 500, body = AppErrorResponse)))]
pub async fn update_app_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    access: Editing<EntityAccess, Authorization>,
    Json(request): Json<UpdateApp>,
) -> Result<Json<AppDetail>, AppsApiError>
where
    Service: AppService,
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

/// Delete an app (owner only).
#[utoipa::path(delete, tag = "apps", operation_id = "delete_app", path = "/apps/{id}",
    params(("id" = uuid::Uuid, Path, description = "The app")),
    responses((status = 204), (status = 401), (status = 403, body = AppErrorResponse),
        (status = 404, body = AppErrorResponse), (status = 500, body = AppErrorResponse)))]
pub async fn delete_app_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    access: Owning<EntityAccess, Authorization>,
) -> Result<StatusCode, AppsApiError>
where
    Service: AppService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    state.service.delete(access.entity_access_receipt).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Move an app to the trash or restore it.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TrashApp {
    /// True to move the app to the trash; false to restore it.
    pub trashed: bool,
}

/// Move an app to the trash, or restore it (owner only). A trashed app is
/// left out of every list and opens for no one until it is restored.
#[utoipa::path(put, tag = "apps", operation_id = "trash_app", path = "/apps/{id}/trash",
    params(("id" = uuid::Uuid, Path, description = "The app")),
    request_body = TrashApp,
    responses((status = 204), (status = 401), (status = 403, body = AppErrorResponse),
        (status = 404, body = AppErrorResponse), (status = 500, body = AppErrorResponse)))]
pub async fn trash_app_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    access: Owning<EntityAccess, Authorization>,
    Json(request): Json<TrashApp>,
) -> Result<StatusCode, AppsApiError>
where
    Service: AppService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    state
        .service
        .set_trashed(access.entity_access_receipt, request.trashed)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// An app's version history, newest first.
#[utoipa::path(get, tag = "apps", operation_id = "list_app_versions", path = "/apps/{id}/versions",
    params(("id" = uuid::Uuid, Path, description = "The app")),
    responses((status = 200, body = Vec<AppVersionSummary>), (status = 401),
        (status = 403, body = AppErrorResponse), (status = 404, body = AppErrorResponse),
        (status = 500, body = AppErrorResponse)))]
pub async fn list_app_versions_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
) -> Result<Json<Vec<AppVersionSummary>>, AppsApiError>
where
    Service: AppService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state.service.versions(access.entity_access_receipt).await?,
    ))
}

/// Bring back an earlier version of an app, saved as a new one.
#[utoipa::path(post, tag = "apps", operation_id = "restore_app_version", path = "/apps/{id}/restore",
    params(("id" = uuid::Uuid, Path, description = "The app")),
    request_body = RestoreApp,
    responses((status = 200, body = AppDetail), (status = 401),
        (status = 403, body = AppErrorResponse), (status = 404, body = AppErrorResponse),
        (status = 409, body = AppErrorResponse), (status = 500, body = AppErrorResponse)))]
pub async fn restore_app_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    access: Editing<EntityAccess, Authorization>,
    Json(request): Json<RestoreApp>,
) -> Result<Json<AppDetail>, AppsApiError>
where
    Service: AppService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state
            .service
            .restore(access.entity_access_receipt, request.version, None)
            .await?,
    ))
}

/// Allow the app's current version to read and write what its manifest
/// declares, for the caller. Needed before the app runs for anyone who did
/// not write that version; a new manifest needs a new consent.
#[utoipa::path(post, tag = "apps", operation_id = "consent_to_app", path = "/apps/{id}/consent",
    params(("id" = uuid::Uuid, Path, description = "The app")),
    request_body = ConsentToApp,
    responses((status = 200, body = AppDetail), (status = 401),
        (status = 403, body = AppErrorResponse), (status = 404, body = AppErrorResponse),
        (status = 409, body = AppErrorResponse), (status = 500, body = AppErrorResponse)))]
pub async fn consent_to_app_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
    Json(request): Json<ConsentToApp>,
) -> Result<Json<AppDetail>, AppsApiError>
where
    Service: AppService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state
            .service
            .consent(access.entity_access_receipt, request.version)
            .await?,
    ))
}

/// The owner of a database a team app needs shares it with the app's team,
/// from the inbox. The server checks again that the app is still shared and
/// still needs that database at that level, and that the caller owns the
/// database and is on the team; it never lowers the team's grant.
#[utoipa::path(post, tag = "apps", operation_id = "approve_app_data_share", path = "/apps/{id}/data-share/approve",
    params(("id" = uuid::Uuid, Path, description = "The app")),
    request_body = ApproveDataShare,
    responses((status = 200, body = SharedDatabase), (status = 400, body = AppErrorResponse),
        (status = 401), (status = 403, body = AppErrorResponse),
        (status = 404, body = AppErrorResponse), (status = 500, body = AppErrorResponse)))]
pub async fn approve_app_data_share_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
    Json(request): Json<ApproveDataShare>,
) -> Result<Json<SharedDatabase>, AppsApiError>
where
    Service: AppService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state
            .service
            .approve_data_share(access.entity_access_receipt, request)
            .await?,
    ))
}

/// Authorize one app bridge method served by an ordinary viewer-scoped API.
/// Consent, the current manifest and the per-viewer per-app Redis limit are
/// checked before the browser host makes that API call.
#[utoipa::path(post, tag = "apps", operation_id = "authorize_app_bridge", path = "/apps/{id}/bridge/authorize",
    params(("id" = uuid::Uuid, Path, description = "The app")),
    request_body = AppBridgeCapability,
    responses((status = 200), (status = 401), (status = 403, body = AppErrorResponse),
        (status = 404, body = AppErrorResponse), (status = 429, body = AppErrorResponse),
        (status = 500, body = AppErrorResponse)))]
pub async fn authorize_app_bridge_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
    Json(capability): Json<AppBridgeCapability>,
) -> Result<Json<serde_json::Value>, AppsApiError>
where
    Service: AppService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    state
        .service
        .authorize_bridge(access.entity_access_receipt, capability)
        .await?;
    Ok(Json(serde_json::json!({})))
}

/// Path of one workspace file an app shows.
#[derive(Debug, Deserialize)]
pub struct FilePath {
    /// The app.
    pub id: String,
    /// The file's document id.
    pub file_id: uuid::Uuid,
}

/// Authorize one `showFile` read: the app's current version declares the
/// file and the caller consented, under the per-viewer per-app limit. The
/// browser host then reads the file through the document API as the caller.
#[utoipa::path(post, tag = "apps", operation_id = "authorize_app_file", path = "/apps/{id}/files/{file_id}/authorize",
    params(("id" = uuid::Uuid, Path, description = "The app"),
        ("file_id" = uuid::Uuid, Path, description = "The file's document id")),
    responses((status = 200), (status = 401), (status = 403, body = AppErrorResponse),
        (status = 404, body = AppErrorResponse), (status = 429, body = AppErrorResponse),
        (status = 500, body = AppErrorResponse)))]
pub async fn authorize_app_file_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
    Path(path): Path<FilePath>,
) -> Result<Json<serde_json::Value>, AppsApiError>
where
    Service: AppService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    state
        .service
        .authorize_file(access.entity_access_receipt, path.file_id)
        .await?;
    Ok(Json(serde_json::json!({})))
}

/// Run one of the app's named queries as the caller. This is how a running
/// app reads workspace records: it names a stored query, never sends one.
#[utoipa::path(post, tag = "apps", operation_id = "run_app_query", path = "/apps/{id}/queries/{name}",
    params(("id" = uuid::Uuid, Path, description = "The app"),
        ("name" = String, Path, description = "The query's name")),
    responses((status = 200, body = QueryResult), (status = 400, body = AppErrorResponse),
        (status = 401), (status = 403, body = AppErrorResponse),
        (status = 404, body = AppErrorResponse), (status = 429, body = AppErrorResponse),
        (status = 500, body = AppErrorResponse)))]
pub async fn run_app_query_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
    Path(path): Path<QueryPath>,
) -> Result<Json<QueryResult>, AppsApiError>
where
    Service: AppService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state
            .service
            .run_query(access.entity_access_receipt, &path.name)
            .await?,
    ))
}

/// Read rows of a table the app declares, as the caller: one `SELECT` that
/// sees only the declared tables of its database. Shares the caller's
/// per-app limit with query runs.
#[utoipa::path(post, tag = "apps", operation_id = "read_app_rows", path = "/apps/{id}/rows/read",
    params(("id" = uuid::Uuid, Path, description = "The app")),
    request_body = ReadAppRows,
    responses((status = 200, body = AppRows), (status = 400, body = AppErrorResponse),
        (status = 401), (status = 403, body = AppErrorResponse),
        (status = 404, body = AppErrorResponse), (status = 429, body = AppErrorResponse),
        (status = 500, body = AppErrorResponse)))]
pub async fn read_app_rows_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
    Json(request): Json<ReadAppRows>,
) -> Result<Json<AppRows>, AppsApiError>
where
    Service: AppService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state
            .service
            .read_rows(access.entity_access_receipt, request)
            .await?,
    ))
}

/// Add a row to a table the app declares it writes, as the caller, under
/// their own edit access to its database.
#[utoipa::path(post, tag = "apps", operation_id = "add_app_row", path = "/apps/{id}/rows/add",
    params(("id" = uuid::Uuid, Path, description = "The app")),
    request_body = AddAppRow,
    responses((status = 200, body = AppRowWritten), (status = 400, body = AppErrorResponse),
        (status = 401), (status = 403, body = AppErrorResponse),
        (status = 404, body = AppErrorResponse), (status = 429, body = AppErrorResponse),
        (status = 500, body = AppErrorResponse)))]
pub async fn add_app_row_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
    RowBody(request): RowBody<AddAppRow>,
) -> Result<Json<AppRowWritten>, AppsApiError>
where
    Service: AppService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state
            .service
            .add_row(access.entity_access_receipt, request)
            .await?,
    ))
}

/// Change a row of a table the app declares it writes, as the caller,
/// under their own edit access to its database.
#[utoipa::path(post, tag = "apps", operation_id = "update_app_row", path = "/apps/{id}/rows/update",
    params(("id" = uuid::Uuid, Path, description = "The app")),
    request_body = UpdateAppRow,
    responses((status = 200, body = AppRowWritten), (status = 400, body = AppErrorResponse),
        (status = 401), (status = 403, body = AppErrorResponse),
        (status = 404, body = AppErrorResponse), (status = 429, body = AppErrorResponse),
        (status = 500, body = AppErrorResponse)))]
pub async fn update_app_row_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
    RowBody(request): RowBody<UpdateAppRow>,
) -> Result<Json<AppRowWritten>, AppsApiError>
where
    Service: AppService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state
            .service
            .update_row(access.entity_access_receipt, request)
            .await?,
    ))
}

/// What can be done with the app's current version, as the caller: its
/// declared actions, named queries and built-in row writes.
#[utoipa::path(get, tag = "apps", operation_id = "list_app_actions", path = "/apps/{id}/actions",
    params(("id" = uuid::Uuid, Path, description = "The app")),
    responses((status = 200, body = AppActions), (status = 401),
        (status = 403, body = AppErrorResponse), (status = 404, body = AppErrorResponse),
        (status = 500, body = AppErrorResponse)))]
pub async fn list_app_actions_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
) -> Result<Json<AppActions>, AppsApiError>
where
    Service: AppService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(state.service.actions(access.entity_access_receipt).await?))
}

/// Run one of the app's actions or named queries as the caller: what the
/// app's buttons run (`workspace.runAction`), and what RunAppAction runs
/// for the AI and MCP clients. Shares the caller's per-app limit.
#[utoipa::path(post, tag = "apps", operation_id = "run_app_action", path = "/apps/{id}/actions/{name}",
    params(("id" = uuid::Uuid, Path, description = "The app"),
        ("name" = String, Path, description = "The action's or query's name")),
    request_body = RunAppAction,
    responses((status = 200, body = AppActionRun), (status = 400, body = AppErrorResponse),
        (status = 401), (status = 403, body = AppErrorResponse),
        (status = 404, body = AppErrorResponse), (status = 429, body = AppErrorResponse),
        (status = 500, body = AppErrorResponse)))]
pub async fn run_app_action_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
    Path(path): Path<QueryPath>,
    RowBody(request): RowBody<RunAppAction>,
) -> Result<Json<AppActionRun>, AppsApiError>
where
    Service: AppService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state
            .service
            .run_action(access.entity_access_receipt, &path.name, request, None)
            .await?,
    ))
}

/// Who the app runs for: the signed-in viewer's workspace user id, email
/// and display name (`workspace.me()`). Their own identity, so no consent.
#[utoipa::path(get, tag = "apps", operation_id = "app_viewer", path = "/apps/{id}/me",
    params(("id" = uuid::Uuid, Path, description = "The app")),
    responses((status = 200, body = AppViewer), (status = 401),
        (status = 403, body = AppErrorResponse), (status = 404, body = AppErrorResponse),
        (status = 500, body = AppErrorResponse)))]
pub async fn app_viewer_handler<Service, EntityAccess, Authorization>(
    State(state): State<AppsRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
) -> Result<Json<AppViewer>, AppsApiError>
where
    Service: AppService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(state.service.me(access.entity_access_receipt).await?))
}

/// Build the apps router, mounted at `/apps`.
pub fn apps_router<Service, EntityAccess, Authorization, RouterState>(
    state: AppsRouterState<Service, EntityAccess, Authorization>,
) -> Router<RouterState>
where
    Service: AppService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
    RouterState: Send + Sync + 'static,
{
    Router::new()
        .route(
            "/",
            get(list_apps_handler::<Service, EntityAccess, Authorization>)
                .post(create_app_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/examples/intake-board",
            post(create_example_app_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}",
            get(get_app_handler::<Service, EntityAccess, Authorization>)
                .patch(update_app_handler::<Service, EntityAccess, Authorization>)
                .delete(delete_app_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/trash",
            put(trash_app_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/versions",
            get(list_app_versions_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/restore",
            post(restore_app_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/consent",
            post(consent_to_app_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/data-share/approve",
            post(approve_app_data_share_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/bridge/authorize",
            post(authorize_app_bridge_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/files/{file_id}/authorize",
            post(authorize_app_file_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/rows/read",
            post(read_app_rows_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/rows/add",
            post(add_app_row_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/rows/update",
            post(update_app_row_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/queries/{name}",
            post(run_app_query_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/me",
            get(app_viewer_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/actions",
            get(list_app_actions_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}/actions/{name}",
            post(run_app_action_handler::<Service, EntityAccess, Authorization>),
        )
        .with_state(state)
}

/// The apps endpoints and their schemas, for the host's OpenAPI document.
#[derive(OpenApi)]
#[openapi(paths(
    create_app_handler,
    create_example_app_handler,
    list_apps_handler,
    get_app_handler,
    update_app_handler,
    delete_app_handler,
    trash_app_handler,
    list_app_versions_handler,
    restore_app_handler,
    consent_to_app_handler,
    approve_app_data_share_handler,
    authorize_app_bridge_handler,
    authorize_app_file_handler,
    read_app_rows_handler,
    add_app_row_handler,
    update_app_row_handler,
    run_app_query_handler,
    list_app_actions_handler,
    run_app_action_handler,
    app_viewer_handler,
))]
pub struct AppsApi;
