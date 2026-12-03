//! Axum router for `/domains`: a business's owners and admins connect,
//! check, make primary and remove hostnames. Handlers take the team admin
//! receipt their extractor minted; the service decides the rest.

#[cfg(test)]
mod test;

use std::sync::Arc;

use axum::extract::{FromRef, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use entity_access::domain::models::AdminTeamRole;
use entity_access::domain::ports::EntityAccessService;
use entity_access::inbound::axum_extractors::MacroUserTeamExtractorV2;
use macro_authorization::{MacroAuthorizationService, MacroAuthorizationState};
use serde::{Deserialize, Serialize};

use crate::domain::dns_hosts::DnsHostView;
use crate::domain::models::{DomainError, DomainView};
use crate::domain::ports::DomainService;

/// Router state for the Domains routes.
pub struct DomainsRouterState<Service, EntityAccess, Authorization> {
    service: Arc<Service>,
    entity_access_service: Arc<EntityAccess>,
    authorization_state: MacroAuthorizationState<Authorization>,
}

impl<Service, EntityAccess, Authorization> Clone
    for DomainsRouterState<Service, EntityAccess, Authorization>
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
    DomainsRouterState<Service, EntityAccess, Authorization>
{
    /// Router state from the domains service, entity access and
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
    FromRef<DomainsRouterState<Service, EntityAccess, Authorization>> for Arc<EntityAccess>
{
    fn from_ref(state: &DomainsRouterState<Service, EntityAccess, Authorization>) -> Self {
        state.entity_access_service.clone()
    }
}

impl<Service, EntityAccess, Authorization>
    FromRef<DomainsRouterState<Service, EntityAccess, Authorization>>
    for MacroAuthorizationState<Authorization>
{
    fn from_ref(state: &DomainsRouterState<Service, EntityAccess, Authorization>) -> Self {
        state.authorization_state.clone()
    }
}

/// A closed set of domain failure codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DomainErrorCode {
    /// Connecting domains is off.
    Disabled,
    /// Not an owner or admin.
    Forbidden,
    /// Not a hostname.
    Invalid,
    /// One of our own names.
    NotAllowed,
    /// Another business holds it.
    Taken,
    /// Too many hostnames.
    TooMany,
    /// Not connected here.
    NotConnected,
    /// Not live yet.
    NotReady,
    /// Something failed.
    Internal,
}

/// The body of a refused or failed domain request.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DomainErrorResponse {
    /// What went wrong.
    pub code: DomainErrorCode,
    /// A message safe to show.
    pub message: String,
}

/// The status and code a failure answers with.
pub fn status_of(error: &DomainError) -> (StatusCode, DomainErrorCode) {
    match error {
        DomainError::Disabled => (StatusCode::NOT_FOUND, DomainErrorCode::Disabled),
        DomainError::Forbidden => (StatusCode::FORBIDDEN, DomainErrorCode::Forbidden),
        DomainError::Invalid => (StatusCode::BAD_REQUEST, DomainErrorCode::Invalid),
        DomainError::NotAllowed => (StatusCode::BAD_REQUEST, DomainErrorCode::NotAllowed),
        DomainError::Taken => (StatusCode::CONFLICT, DomainErrorCode::Taken),
        DomainError::TooMany => (StatusCode::BAD_REQUEST, DomainErrorCode::TooMany),
        DomainError::NotConnected => (StatusCode::NOT_FOUND, DomainErrorCode::NotConnected),
        DomainError::NotReady => (StatusCode::CONFLICT, DomainErrorCode::NotReady),
        DomainError::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, DomainErrorCode::Internal),
    }
}

/// A domain request's failure as an HTTP response.
#[derive(Debug)]
pub struct DomainsApiError(pub DomainError);

impl From<DomainError> for DomainsApiError {
    fn from(error: DomainError) -> Self {
        Self(error)
    }
}

impl IntoResponse for DomainsApiError {
    fn into_response(self) -> Response {
        let (status, code) = status_of(&self.0);
        let message = match code {
            DomainErrorCode::Internal => {
                tracing::error!(error = ?self.0, "domain request failed");
                "internal server error".to_owned()
            }
            _ => self.0.to_string(),
        };
        (status, Json(DomainErrorResponse { code, message })).into_response()
    }
}

/// A hostname to connect.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectDomain {
    /// The hostname, e.g. tools.example.com.
    pub hostname: String,
}

type Admin<A, Auth> = MacroUserTeamExtractorV2<AdminTeamRole, A, Auth>;

/// The business's hostnames, each checked now.
#[utoipa::path(get, path = "/domains", responses((status = 200, body = Vec<DomainView>), (status = 403, body = DomainErrorResponse)), tag = "domains")]
pub async fn list_domains_handler<Service, EntityAccess, Authorization>(
    access: Admin<EntityAccess, Authorization>,
    State(state): State<DomainsRouterState<Service, EntityAccess, Authorization>>,
) -> Result<Json<Vec<DomainView>>, DomainsApiError>
where
    Service: DomainService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state.service.list(access.entity_access_receipt).await?,
    ))
}

/// Connect a hostname; answers the DNS records to add.
#[utoipa::path(post, path = "/domains", request_body = ConnectDomain, responses((status = 200, body = DomainView), (status = 400, body = DomainErrorResponse), (status = 409, body = DomainErrorResponse)), tag = "domains")]
pub async fn connect_domain_handler<Service, EntityAccess, Authorization>(
    access: Admin<EntityAccess, Authorization>,
    State(state): State<DomainsRouterState<Service, EntityAccess, Authorization>>,
    Json(request): Json<ConnectDomain>,
) -> Result<Json<DomainView>, DomainsApiError>
where
    Service: DomainService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state
            .service
            .connect(access.entity_access_receipt, &request.hostname)
            .await?,
    ))
}

/// Check a hostname now.
#[utoipa::path(post, path = "/domains/{hostname}/check", params(("hostname" = String, Path)), responses((status = 200, body = DomainView), (status = 404, body = DomainErrorResponse)), tag = "domains")]
pub async fn check_domain_handler<Service, EntityAccess, Authorization>(
    access: Admin<EntityAccess, Authorization>,
    State(state): State<DomainsRouterState<Service, EntityAccess, Authorization>>,
    Path(hostname): Path<String>,
) -> Result<Json<DomainView>, DomainsApiError>
where
    Service: DomainService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state
            .service
            .status(access.entity_access_receipt, &hostname)
            .await?,
    ))
}

/// Make a live hostname the one links use.
#[utoipa::path(post, path = "/domains/{hostname}/primary", params(("hostname" = String, Path)), responses((status = 200, body = DomainView), (status = 409, body = DomainErrorResponse)), tag = "domains")]
pub async fn primary_domain_handler<Service, EntityAccess, Authorization>(
    access: Admin<EntityAccess, Authorization>,
    State(state): State<DomainsRouterState<Service, EntityAccess, Authorization>>,
    Path(hostname): Path<String>,
) -> Result<Json<DomainView>, DomainsApiError>
where
    Service: DomainService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state
            .service
            .set_primary(access.entity_access_receipt, &hostname)
            .await?,
    ))
}

/// Where a hostname's DNS is managed, and whether the workspace can add its
/// record there once that provider is connected.
#[utoipa::path(get, path = "/domains/{hostname}/dns-host", params(("hostname" = String, Path)), responses((status = 200, body = DnsHostView), (status = 400, body = DomainErrorResponse)), tag = "domains")]
pub async fn dns_host_handler<Service, EntityAccess, Authorization>(
    access: Admin<EntityAccess, Authorization>,
    State(state): State<DomainsRouterState<Service, EntityAccess, Authorization>>,
    Path(hostname): Path<String>,
) -> Result<Json<DnsHostView>, DomainsApiError>
where
    Service: DomainService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    Ok(Json(
        state
            .service
            .dns_host(access.entity_access_receipt, &hostname)
            .await?,
    ))
}

/// Disconnect a hostname: it stops being served at once.
#[utoipa::path(delete, path = "/domains/{hostname}", params(("hostname" = String, Path)), responses((status = 204), (status = 404, body = DomainErrorResponse)), tag = "domains")]
pub async fn remove_domain_handler<Service, EntityAccess, Authorization>(
    access: Admin<EntityAccess, Authorization>,
    State(state): State<DomainsRouterState<Service, EntityAccess, Authorization>>,
    Path(hostname): Path<String>,
) -> Result<StatusCode, DomainsApiError>
where
    Service: DomainService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
{
    state
        .service
        .remove(access.entity_access_receipt, &hostname)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Build the Domains router, mounted at `/domains`.
pub fn domains_router<Service, EntityAccess, Authorization, RouterState>(
    state: DomainsRouterState<Service, EntityAccess, Authorization>,
) -> Router<RouterState>
where
    Service: DomainService,
    EntityAccess: EntityAccessService,
    Authorization: MacroAuthorizationService,
    RouterState: Send + Sync + 'static,
{
    Router::new()
        .route(
            "/",
            get(list_domains_handler::<Service, EntityAccess, Authorization>)
                .post(connect_domain_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{hostname}",
            axum::routing::delete(remove_domain_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{hostname}/check",
            post(check_domain_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{hostname}/dns-host",
            get(dns_host_handler::<Service, EntityAccess, Authorization>),
        )
        .route(
            "/{hostname}/primary",
            post(primary_domain_handler::<Service, EntityAccess, Authorization>),
        )
        .with_state(state)
}

/// The Domains endpoints, for the host's OpenAPI document.
#[derive(utoipa::OpenApi)]
#[openapi(paths(
    list_domains_handler,
    connect_domain_handler,
    check_domain_handler,
    primary_domain_handler,
    dns_host_handler,
    remove_domain_handler,
))]
pub struct DomainsApi;
