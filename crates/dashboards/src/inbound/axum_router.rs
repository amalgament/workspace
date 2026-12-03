//! Axum router for `/dashboards`. Handlers take the receipt their extractor
//! minted at the level the use case needs; the service decides the rest.

#[cfg(test)]
mod test;

use std::sync::Arc;

use axum::extract::{FromRef, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use entity_access::domain::models::{EditAccessLevel, OwnerAccessLevel, ViewAccessLevel};
use entity_access::domain::ports::EntityAccessService;
use entity_access::inbound::axum_extractors::DashboardAccessLevelExtractor;
use macro_authorization::{
    MacroAuthorizationExtractor, MacroAuthorizationService, MacroAuthorizationState, UserOrInternal,
};
use serde::Serialize;
use utoipa::OpenApi;

use crate::domain::models::{
    CreateDashboard, DashboardError, DashboardSummary, RenderedDashboard, UpdateDashboard,
};
use crate::domain::ports::DashboardService;

/// Router state for the dashboards endpoints.
pub struct DashboardsRouterState<Service, EntityAccess, Authorization> {
    service: Arc<Service>,
    entity_access_service: Arc<EntityAccess>,
    authorization_state: MacroAuthorizationState<Authorization>,
}

impl<Service, EntityAccess, Authorization> Clone
    for DashboardsRouterState<Service, EntityAccess, Authorization>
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
    DashboardsRouterState<Service, EntityAccess, Authorization>
{
    /// Router state from the dashboards service, entity access and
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
    FromRef<DashboardsRouterState<Service, EntityAccess, Authorization>> for Arc<EntityAccess>
{
    fn from_ref(state: &DashboardsRouterState<Service, EntityAccess, Authorization>) -> Self {
        state.entity_access_service.clone()
    }
}

impl<Service, EntityAccess, Authorization>
    FromRef<DashboardsRouterState<Service, EntityAccess, Authorization>>
    for MacroAuthorizationState<Authorization>
{
    fn from_ref(state: &DashboardsRouterState<Service, EntityAccess, Authorization>) -> Self {
        state.authorization_state.clone()
    }
}

/// A closed set of dashboard failure codes.
#[derive(Debug, Clone, Copy, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DashboardErrorCode {
    /// The dashboard does not exist.
    NotFound,
    /// The caller lacks the access the request needs.
    Forbidden,
    /// The dashboard belongs to another team.
    OtherTeam,
    /// The request is malformed.
    Invalid,
    /// Something failed on the server.
    Internal,
}

/// The body of a refused or failed dashboard request.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardErrorResponse {
    /// What went wrong.
    pub code: DashboardErrorCode,
    /// A message safe to show.
    pub message: String,
}

/// A dashboard request's failure as an HTTP response.
#[derive(Debug)]
pub struct DashboardsApiError(pub DashboardError);

impl From<DashboardError> for DashboardsApiError {
    fn from(error: DashboardError) -> Self {
        Self(error)
    }
}

impl IntoResponse for DashboardsApiError {
    fn into_response(self) -> Response {
        let (status, code) = match &self.0 {
            DashboardError::NotFound => (StatusCode::NOT_FOUND, DashboardErrorCode::NotFound),
            DashboardError::Forbidden => (StatusCode::FORBIDDEN, DashboardErrorCode::Forbidden),
            DashboardError::OtherTeam => (StatusCode::FORBIDDEN, DashboardErrorCode::OtherTeam),
            DashboardError::NoTeam
            | DashboardError::Invalid(_)
            | DashboardError::InvalidWidget { .. } => {
                (StatusCode::BAD_REQUEST, DashboardErrorCode::Invalid)
            }
            DashboardError::Access(_) | DashboardError::Internal(_) => {
                tracing::error!(error = ?self.0, "dashboard request failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    DashboardErrorCode::Internal,
                )
            }
        };
        let message = match code {
            DashboardErrorCode::Internal => "internal server error".to_owned(),
            _ => self.0.to_string(),
        };
        (status, Json(DashboardErrorResponse { code, message })).into_response()
    }
}

type Viewing<A, Auth> = DashboardAccessLevelExtractor<ViewAccessLevel, A, Auth>;
type Editing<A, Auth> = DashboardAccessLevelExtractor<EditAccessLevel, A, Auth>;
type Owning<A, Auth> = DashboardAccessLevelExtractor<OwnerAccessLevel, A, Auth>;

/// Create a private or team dashboard owned by the caller, on the caller's
/// team.
#[utoipa::path(post, tag = "dashboards", operation_id = "create_dashboard", path = "/dashboards",
    request_body = CreateDashboard,
    responses((status = 201, body = RenderedDashboard), (status = 400, body = DashboardErrorResponse),
        (status = 401), (status = 500, body = DashboardErrorResponse)))]
pub async fn create_dashboard_handler<Service, EntityAccess, Authorization>(
    State(state): State<DashboardsRouterState<Service, EntityAccess, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Json(request): Json<CreateDashboard>,
) -> Result<(StatusCode, Json<RenderedDashboard>), DashboardsApiError>
where
    Service: DashboardService,
    Authorization: MacroAuthorizationService,
{
    let creator = user.authorization.user.macro_user_id.clone();
    let created = state.service.create(creator, request).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// The dashboards the caller can open on their team, most recently changed
/// first.
#[utoipa::path(get, tag = "dashboards", operation_id = "list_dashboards", path = "/dashboards",
    responses((status = 200, body = Vec<DashboardSummary>), (status = 401),
        (status = 500, body = DashboardErrorResponse)))]
pub async fn list_dashboards_handler<Service, EntityAccess, Authorization>(
    State(state): State<DashboardsRouterState<Service, EntityAccess, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
) -> Result<Json<Vec<DashboardSummary>>, DashboardsApiError>
where
    Service: DashboardService,
    Authorization: MacroAuthorizationService,
{
    let viewer = user.authorization.user.macro_user_id.clone();
    Ok(Json(state.service.list(viewer).await?))
}

/// Read a dashboard. Every widget's query runs as the caller, so each card
/// shows only records the caller may open, with its as-of time and records.
#[utoipa::path(get, tag = "dashboards", operation_id = "get_dashboard", path = "/dashboards/{id}",
    params(("id" = uuid::Uuid, Path, description = "The dashboard")),
    responses((status = 200, body = RenderedDashboard), (status = 401),
        (status = 403, body = DashboardErrorResponse), (status = 404, body = DashboardErrorResponse),
        (status = 500, body = DashboardErrorResponse)))]
pub async fn get_dashboard_handler<Service, EntityAccess, Authorization>(
    State(state): State<DashboardsRouterState<Service, EntityAccess, Authorization>>,
    access: Viewing<EntityAccess, Authorization>,
) -> Result<Json<RenderedDashboard>, DashboardsApiError>
where
    Service: DashboardService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(state.service.get(access.entity_access_receipt).await?))
}

/// Change a dashboard's title or widgets (edit), or its sharing (owner).
#[utoipa::path(patch, tag = "dashboards", operation_id = "update_dashboard", path = "/dashboards/{id}",
    params(("id" = uuid::Uuid, Path, description = "The dashboard")),
    request_body = UpdateDashboard,
    responses((status = 200, body = RenderedDashboard), (status = 400, body = DashboardErrorResponse),
        (status = 401), (status = 403, body = DashboardErrorResponse),
        (status = 404, body = DashboardErrorResponse), (status = 500, body = DashboardErrorResponse)))]
pub async fn update_dashboard_handler<Service, EntityAccess, Authorization>(
    State(state): State<DashboardsRouterState<Service, EntityAccess, Authorization>>,
    access: Editing<EntityAccess, Authorization>,
    Json(request): Json<UpdateDashboard>,
) -> Result<Json<RenderedDashboard>, DashboardsApiError>
where
    Service: DashboardService,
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

/// Delete a dashboard (owner only).
#[utoipa::path(delete, tag = "dashboards", operation_id = "delete_dashboard", path = "/dashboards/{id}",
    params(("id" = uuid::Uuid, Path, description = "The dashboard")),
    responses((status = 204), (status = 401), (status = 403, body = DashboardErrorResponse),
        (status = 404, body = DashboardErrorResponse), (status = 500, body = DashboardErrorResponse)))]
pub async fn delete_dashboard_handler<Service, EntityAccess, Authorization>(
    State(state): State<DashboardsRouterState<Service, EntityAccess, Authorization>>,
    access: Owning<EntityAccess, Authorization>,
) -> Result<StatusCode, DashboardsApiError>
where
    Service: DashboardService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    state.service.delete(access.entity_access_receipt).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Build the dashboards router, mounted at `/dashboards`.
pub fn dashboards_router<Service, EntityAccess, Authorization, RouterState>(
    state: DashboardsRouterState<Service, EntityAccess, Authorization>,
) -> Router<RouterState>
where
    Service: DashboardService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
    RouterState: Send + Sync + 'static,
{
    Router::new()
        .route(
            "/",
            get(list_dashboards_handler::<Service, EntityAccess, Authorization>)
                .post(create_dashboard_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{id}",
            get(get_dashboard_handler::<Service, EntityAccess, Authorization>)
                .patch(update_dashboard_handler::<Service, EntityAccess, Authorization>)
                .delete(delete_dashboard_handler::<Service, EntityAccess, Authorization>),
        )
        .with_state(state)
}

/// The dashboards endpoints and their schemas, for the host's OpenAPI
/// document.
#[derive(OpenApi)]
#[openapi(paths(
    create_dashboard_handler,
    list_dashboards_handler,
    get_dashboard_handler,
    update_dashboard_handler,
    delete_dashboard_handler,
))]
pub struct DashboardsApi;
