//! Axum router for `/app-publications/{id}`: the owner reads, publishes and
//! takes down an app's publication. Handlers take the owner receipt their
//! extractor minted; the service decides the rest.

#[cfg(test)]
mod test;

use std::sync::Arc;

use axum::extract::{FromRef, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use entity_access::domain::models::OwnerAccessLevel;
use entity_access::domain::ports::EntityAccessService;
use entity_access::inbound::axum_extractors::AppAccessLevelExtractor;
use macro_authorization::{MacroAuthorizationService, MacroAuthorizationState};
use serde::Serialize;

use crate::domain::models::{PublicationView, PublishApp, PublishingError};
use crate::domain::ports::PublishingService;

/// Router state for the owner's publication routes.
pub struct PublishingRouterState<Service, EntityAccess, Authorization> {
    service: Arc<Service>,
    entity_access_service: Arc<EntityAccess>,
    authorization_state: MacroAuthorizationState<Authorization>,
}

impl<Service, EntityAccess, Authorization> Clone
    for PublishingRouterState<Service, EntityAccess, Authorization>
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
    PublishingRouterState<Service, EntityAccess, Authorization>
{
    /// Router state from the publishing service, entity access and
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
    FromRef<PublishingRouterState<Service, EntityAccess, Authorization>> for Arc<EntityAccess>
{
    fn from_ref(state: &PublishingRouterState<Service, EntityAccess, Authorization>) -> Self {
        state.entity_access_service.clone()
    }
}

impl<Service, EntityAccess, Authorization>
    FromRef<PublishingRouterState<Service, EntityAccess, Authorization>>
    for MacroAuthorizationState<Authorization>
{
    fn from_ref(state: &PublishingRouterState<Service, EntityAccess, Authorization>) -> Self {
        state.authorization_state.clone()
    }
}

/// A closed set of owner-side failure codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PublishingErrorCode {
    /// Publishing is off on this server.
    Disabled,
    /// The app does not exist.
    NotFound,
    /// The business has no live domain to publish on.
    NoDomain,
    /// The caller is not the owner.
    Forbidden,
    /// The request or the version can't be published as asked.
    Invalid,
    /// Something failed on the server.
    Internal,
}

/// The body of a refused or failed owner request.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublishingErrorResponse {
    /// What went wrong.
    pub code: PublishingErrorCode,
    /// A message safe to show.
    pub message: String,
}

/// An owner request's failure as an HTTP response.
#[derive(Debug)]
pub struct PublishingApiError(pub PublishingError);

impl From<PublishingError> for PublishingApiError {
    fn from(error: PublishingError) -> Self {
        Self(error)
    }
}

/// The status and code an owner-side failure answers with.
pub fn owner_status(error: &PublishingError) -> (StatusCode, PublishingErrorCode) {
    match error {
        PublishingError::Disabled => (StatusCode::NOT_FOUND, PublishingErrorCode::Disabled),
        PublishingError::NoDomain => (StatusCode::CONFLICT, PublishingErrorCode::NoDomain),
        PublishingError::NotApproved => (StatusCode::CONFLICT, PublishingErrorCode::Invalid),
        PublishingError::NotFound | PublishingError::NotPublished => {
            (StatusCode::NOT_FOUND, PublishingErrorCode::NotFound)
        }
        PublishingError::Forbidden
        | PublishingError::SignIn
        | PublishingError::Refused(_)
        | PublishingError::NotAvailable => {
            (StatusCode::FORBIDDEN, PublishingErrorCode::Forbidden)
        }
        PublishingError::Policy(_)
        | PublishingError::Invalid(_)
        | PublishingError::Data(_)
        | PublishingError::SlowDown => (StatusCode::BAD_REQUEST, PublishingErrorCode::Invalid),
        PublishingError::Internal(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            PublishingErrorCode::Internal,
        ),
    }
}

impl IntoResponse for PublishingApiError {
    fn into_response(self) -> Response {
        let (status, code) = owner_status(&self.0);
        let message = match code {
            PublishingErrorCode::Internal => {
                tracing::error!(error = ?self.0, "publication request failed");
                "internal server error".to_owned()
            }
            _ => self.0.to_string(),
        };
        (status, Json(PublishingErrorResponse { code, message })).into_response()
    }
}

/// The answer to taking a publication down.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Unpublished {
    /// False when the app was not published.
    pub unpublished: bool,
}

type Owning<A, Auth> = AppAccessLevelExtractor<OwnerAccessLevel, A, Auth>;

/// The app's publication, or null.
#[utoipa::path(
    get,
    path = "/app-publications/{id}",
    params(("id" = uuid::Uuid, Path, description = "The app")),
    responses(
        (status = 200, body = Option<PublicationView>),
        (status = 403, body = PublishingErrorResponse),
        (status = 404, body = PublishingErrorResponse),
    ),
    tag = "apps"
)]
pub async fn get_publication_handler<Service, EntityAccess, Authorization>(
    access: Owning<EntityAccess, Authorization>,
    State(state): State<PublishingRouterState<Service, EntityAccess, Authorization>>,
) -> Result<Json<Option<PublicationView>>, PublishingApiError>
where
    Service: PublishingService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state
            .service
            .publication(access.entity_access_receipt)
            .await?,
    ))
}

/// Publish the app's current version, or publish it again with new
/// choices. The link stays the same.
#[utoipa::path(
    put,
    path = "/app-publications/{id}",
    params(("id" = uuid::Uuid, Path, description = "The app")),
    request_body = PublishApp,
    responses(
        (status = 200, body = PublicationView),
        (status = 400, body = PublishingErrorResponse),
        (status = 403, body = PublishingErrorResponse),
        (status = 404, body = PublishingErrorResponse),
    ),
    tag = "apps"
)]
pub async fn publish_handler<Service, EntityAccess, Authorization>(
    access: Owning<EntityAccess, Authorization>,
    State(state): State<PublishingRouterState<Service, EntityAccess, Authorization>>,
    user: macro_authorization::MacroAuthorizationExtractor<
        Authorization,
        macro_authorization::UserOrInternal,
    >,
    headers: axum::http::HeaderMap,
    Json(request): Json<PublishApp>,
) -> Result<Json<PublicationView>, Response>
where
    Service: PublishingService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    // Publishing puts the app at a link for people outside the workspace:
    // only a person in their own session does it (owner decision,
    // 2026-11-25); a program, API key or token is refused.
    if !user.authorization.may_reach_outside(&headers) {
        return Err((
            StatusCode::FORBIDDEN,
            Json(PublishingErrorResponse {
                code: PublishingErrorCode::Forbidden,
                message: macro_authorization::PROGRAM_OUTWARD_REFUSAL.to_owned(),
            }),
        )
            .into_response());
    }
    Ok(Json(
        state
            .service
            .publish(access.entity_access_receipt, request)
            .await
            .map_err(|error| PublishingApiError::from(error).into_response())?,
    ))
}

/// Take the app down: its link stops working at once.
#[utoipa::path(
    delete,
    path = "/app-publications/{id}",
    params(("id" = uuid::Uuid, Path, description = "The app")),
    responses(
        (status = 200, body = Unpublished),
        (status = 403, body = PublishingErrorResponse),
        (status = 404, body = PublishingErrorResponse),
    ),
    tag = "apps"
)]
pub async fn unpublish_handler<Service, EntityAccess, Authorization>(
    access: Owning<EntityAccess, Authorization>,
    State(state): State<PublishingRouterState<Service, EntityAccess, Authorization>>,
) -> Result<Json<Unpublished>, PublishingApiError>
where
    Service: PublishingService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(Unpublished {
        unpublished: state
            .service
            .unpublish(access.entity_access_receipt)
            .await?,
    }))
}

/// Build the owner's router, mounted at `/app-publications`.
pub fn publishing_router<Service, EntityAccess, Authorization, RouterState>(
    state: PublishingRouterState<Service, EntityAccess, Authorization>,
) -> Router<RouterState>
where
    Service: PublishingService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
    RouterState: Send + Sync + 'static,
{
    Router::new()
        .route(
            "/{id}",
            get(get_publication_handler::<Service, EntityAccess, Authorization>)
                .put(publish_handler::<Service, EntityAccess, Authorization>)
                .delete(unpublish_handler::<Service, EntityAccess, Authorization>),
        )
        .with_state(state)
}

/// The owner's publication endpoints, for the host's OpenAPI document.
#[derive(utoipa::OpenApi)]
#[openapi(paths(get_publication_handler, publish_handler, unpublish_handler))]
pub struct PublishingApi;
