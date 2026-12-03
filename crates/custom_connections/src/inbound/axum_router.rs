//! `/custom-connections` for a team's owners and admins, from their own
//! signed-in session only: never an API token, an agent or the AI's tools,
//! since these routes take and replace logins. No route ever answers a
//! secret.

#[cfg(test)]
mod test;

use std::sync::Arc;

use axum::extract::{FromRef, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use macro_authorization::{
    CredentialOrigin, MacroAuthorizationExtractor, MacroAuthorizationService,
    MacroAuthorizationState, UserOrInternal,
};
use macro_user_id::user_id::MacroUserIdStr;
use serde::{Deserialize, Serialize};
use utoipa::OpenApi;
use uuid::Uuid;

use crate::domain::models::{
    AuthSettings, ConnectionAccess, ConnectionError, ConnectionSummary, ConnectionTest,
    CreatedConnection, FieldGuide, NewConnection, ReadPath, Secrets, TeamConnectionSettings,
    WriteOperation,
};
use crate::domain::ports::ConnectionService;

/// Router state.
pub struct CustomConnectionsRouterState<Service, Authorization> {
    service: Arc<Service>,
    authorization_state: MacroAuthorizationState<Authorization>,
}

impl<Service, Authorization> Clone for CustomConnectionsRouterState<Service, Authorization> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            authorization_state: self.authorization_state.clone(),
        }
    }
}

impl<Service, Authorization> CustomConnectionsRouterState<Service, Authorization> {
    /// Router state from the service and authorization.
    pub fn new(
        service: Arc<Service>,
        authorization_state: MacroAuthorizationState<Authorization>,
    ) -> Self {
        Self {
            service,
            authorization_state,
        }
    }
}

impl<Service, Authorization> FromRef<CustomConnectionsRouterState<Service, Authorization>>
    for MacroAuthorizationState<Authorization>
{
    fn from_ref(state: &CustomConnectionsRouterState<Service, Authorization>) -> Self {
        state.authorization_state.clone()
    }
}

/// An error answer; never a secret.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct CustomConnectionErrorResponse {
    /// What went wrong.
    pub message: String,
}

/// A connection error as an HTTP answer.
#[derive(Debug)]
pub struct CustomConnectionsApiError(pub ConnectionError);

impl From<ConnectionError> for CustomConnectionsApiError {
    fn from(error: ConnectionError) -> Self {
        Self(error)
    }
}

impl IntoResponse for CustomConnectionsApiError {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            ConnectionError::NotFound => StatusCode::NOT_FOUND,
            ConnectionError::Forbidden => StatusCode::FORBIDDEN,
            ConnectionError::NoTeam | ConnectionError::Invalid(_) => StatusCode::BAD_REQUEST,
            ConnectionError::NameTaken(_) => StatusCode::CONFLICT,
            ConnectionError::Internal(report) => {
                tracing::error!(error = ?report, "custom connection request failed");
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        let message = match &self.0 {
            ConnectionError::Internal(_) => "internal server error".to_owned(),
            other => other.to_string(),
        };
        (status, Json(CustomConnectionErrorResponse { message })).into_response()
    }
}

/// A new connection, with its login when the person types it now.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateCustomConnection {
    /// A short name.
    pub name: String,
    /// The exact https hostnames calls may go to; the first is the default.
    pub hosts: Vec<String>,
    /// How it logs in, without the secrets.
    pub auth: AuthSettings,
    /// What it may read, proposed for confirmation.
    #[serde(default)]
    pub read_paths: Vec<ReadPath>,
    /// The changes it may make, proposed for confirmation.
    #[serde(default)]
    pub operations: Vec<WriteOperation>,
    /// What the person sees for each field of the login.
    #[serde(default)]
    pub field_guides: Vec<FieldGuide>,
    /// A harmless path "Test the connection" reads on the first host.
    #[serde(default)]
    pub test_path: Option<String>,
    /// The login. Left out, the connection waits for it.
    #[serde(default)]
    pub secrets: Option<Secrets>,
}

/// A new OAuth token URL for a connection.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangeCustomConnectionSignIn {
    /// The https URL tokens come from: on the API host or a separate token
    /// host. Moving it to another host un-confirms the connection.
    pub token_url: String,
}

/// A connection's whole new login.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceCustomConnectionSecrets {
    /// Every field the login's kind needs.
    pub secrets: Secrets,
    /// The host the page showed this login is sent to for sign-in: the
    /// `tokenHost` when there is one, else the API host. Required; a login
    /// is refused once the connection signs in anywhere else.
    pub sign_in_host: String,
}

/// The person, once their credential is their own signed-in session.
fn session_person<Authorization: MacroAuthorizationService>(
    user: &MacroAuthorizationExtractor<Authorization, UserOrInternal>,
) -> Result<MacroUserIdStr<'static>, CustomConnectionsApiError> {
    let person = &user.authorization.user;
    if person.origin != CredentialOrigin::Session || person.agent_id.is_some() {
        return Err(CustomConnectionsApiError(ConnectionError::Forbidden));
    }
    Ok(person.macro_user_id.clone())
}

/// Make a connection on the caller's team. Answers it without its login.
#[utoipa::path(post, tag = "custom_connections", operation_id = "create_custom_connection",
    path = "/custom-connections", request_body = CreateCustomConnection,
    responses((status = 201, body = CreatedConnection), (status = 400, body = CustomConnectionErrorResponse),
        (status = 401), (status = 403, body = CustomConnectionErrorResponse),
        (status = 409, body = CustomConnectionErrorResponse), (status = 500, body = CustomConnectionErrorResponse)))]
pub async fn create_handler<Service, Authorization>(
    State(state): State<CustomConnectionsRouterState<Service, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Json(request): Json<CreateCustomConnection>,
) -> Result<(StatusCode, Json<CreatedConnection>), CustomConnectionsApiError>
where
    Service: ConnectionService,
    Authorization: MacroAuthorizationService,
{
    let person = session_person(&user)?;
    let created = state
        .service
        .create(
            &person,
            NewConnection {
                name: request.name,
                hosts: request.hosts,
                auth: request.auth,
                read_paths: request.read_paths,
                operations: request.operations,
                field_guides: request.field_guides,
                test_path: request.test_path,
            },
            request.secrets,
        )
        .await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// The caller's team's connections, without their logins.
#[utoipa::path(get, tag = "custom_connections", operation_id = "list_custom_connections",
    path = "/custom-connections",
    responses((status = 200, body = Vec<ConnectionSummary>), (status = 401),
        (status = 403, body = CustomConnectionErrorResponse), (status = 500, body = CustomConnectionErrorResponse)))]
pub async fn list_handler<Service, Authorization>(
    State(state): State<CustomConnectionsRouterState<Service, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
) -> Result<Json<Vec<ConnectionSummary>>, CustomConnectionsApiError>
where
    Service: ConnectionService,
    Authorization: MacroAuthorizationService,
{
    let person = session_person(&user)?;
    Ok(Json(state.service.list(&person).await?))
}

/// One connection, without its login.
#[utoipa::path(get, tag = "custom_connections", operation_id = "get_custom_connection",
    path = "/custom-connections/{id}", params(("id" = Uuid, Path, description = "The connection")),
    responses((status = 200, body = ConnectionSummary), (status = 401),
        (status = 403, body = CustomConnectionErrorResponse), (status = 404, body = CustomConnectionErrorResponse)))]
pub async fn get_handler<Service, Authorization>(
    State(state): State<CustomConnectionsRouterState<Service, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Path(id): Path<Uuid>,
) -> Result<Json<ConnectionSummary>, CustomConnectionsApiError>
where
    Service: ConnectionService,
    Authorization: MacroAuthorizationService,
{
    let person = session_person(&user)?;
    Ok(Json(state.service.get(&person, id).await?))
}

/// Replace a connection's whole login.
#[utoipa::path(put, tag = "custom_connections", operation_id = "replace_custom_connection_secrets",
    path = "/custom-connections/{id}/secrets", params(("id" = Uuid, Path, description = "The connection")),
    request_body = ReplaceCustomConnectionSecrets,
    responses((status = 200, body = ConnectionSummary), (status = 400, body = CustomConnectionErrorResponse),
        (status = 401), (status = 403, body = CustomConnectionErrorResponse), (status = 404, body = CustomConnectionErrorResponse)))]
pub async fn replace_secrets_handler<Service, Authorization>(
    State(state): State<CustomConnectionsRouterState<Service, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Path(id): Path<Uuid>,
    Json(request): Json<ReplaceCustomConnectionSecrets>,
) -> Result<Json<ConnectionSummary>, CustomConnectionsApiError>
where
    Service: ConnectionService,
    Authorization: MacroAuthorizationService,
{
    let person = session_person(&user)?;
    Ok(Json(
        state
            .service
            .replace_secrets(&person, id, request.secrets, request.sign_in_host)
            .await?,
    ))
}

/// Make one GET to the connection's test path with its login, and answer
/// only whether it was accepted: never anything the API said.
#[utoipa::path(post, tag = "custom_connections", operation_id = "test_custom_connection",
    path = "/custom-connections/{id}/test", params(("id" = Uuid, Path, description = "The connection")),
    responses((status = 200, body = ConnectionTest), (status = 401),
        (status = 403, body = CustomConnectionErrorResponse), (status = 404, body = CustomConnectionErrorResponse)))]
pub async fn test_handler<Service, Authorization>(
    State(state): State<CustomConnectionsRouterState<Service, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Path(id): Path<Uuid>,
) -> Result<Json<ConnectionTest>, CustomConnectionsApiError>
where
    Service: ConnectionService,
    Authorization: MacroAuthorizationService,
{
    let person = session_person(&user)?;
    Ok(Json(state.service.test(&person, id).await?))
}

/// Confirm what a connection may read and change: the proposed items the
/// person kept. Only then is anything called through it.
#[utoipa::path(put, tag = "custom_connections", operation_id = "confirm_custom_connection_access",
    path = "/custom-connections/{id}/access", params(("id" = Uuid, Path, description = "The connection")),
    request_body = ConnectionAccess,
    responses((status = 200, body = ConnectionSummary), (status = 400, body = CustomConnectionErrorResponse),
        (status = 401), (status = 403, body = CustomConnectionErrorResponse), (status = 404, body = CustomConnectionErrorResponse)))]
pub async fn confirm_access_handler<Service, Authorization>(
    State(state): State<CustomConnectionsRouterState<Service, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Path(id): Path<Uuid>,
    Json(request): Json<ConnectionAccess>,
) -> Result<Json<ConnectionSummary>, CustomConnectionsApiError>
where
    Service: ConnectionService,
    Authorization: MacroAuthorizationService,
{
    let person = session_person(&user)?;
    Ok(Json(
        state.service.confirm_access(&person, id, request).await?,
    ))
}

/// Change where an OAuth connection signs in. A new token host un-confirms
/// the connection until an owner or admin confirms it again.
#[utoipa::path(put, tag = "custom_connections", operation_id = "change_custom_connection_sign_in",
    path = "/custom-connections/{id}/sign-in", params(("id" = Uuid, Path, description = "The connection")),
    request_body = ChangeCustomConnectionSignIn,
    responses((status = 200, body = ConnectionSummary), (status = 400, body = CustomConnectionErrorResponse),
        (status = 401), (status = 403, body = CustomConnectionErrorResponse), (status = 404, body = CustomConnectionErrorResponse)))]
pub async fn change_sign_in_handler<Service, Authorization>(
    State(state): State<CustomConnectionsRouterState<Service, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Path(id): Path<Uuid>,
    Json(request): Json<ChangeCustomConnectionSignIn>,
) -> Result<Json<ConnectionSummary>, CustomConnectionsApiError>
where
    Service: ConnectionService,
    Authorization: MacroAuthorizationService,
{
    let person = session_person(&user)?;
    Ok(Json(
        state
            .service
            .change_token_url(&person, id, request.token_url)
            .await?,
    ))
}

/// Delete a connection. Its login stays valid at the API until revoked
/// there.
#[utoipa::path(delete, tag = "custom_connections", operation_id = "delete_custom_connection",
    path = "/custom-connections/{id}", params(("id" = Uuid, Path, description = "The connection")),
    responses((status = 204), (status = 401), (status = 403, body = CustomConnectionErrorResponse),
        (status = 404, body = CustomConnectionErrorResponse)))]
pub async fn delete_handler<Service, Authorization>(
    State(state): State<CustomConnectionsRouterState<Service, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, CustomConnectionsApiError>
where
    Service: ConnectionService,
    Authorization: MacroAuthorizationService,
{
    let person = session_person(&user)?;
    state.service.delete(&person, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A team's choice of whether its members may make connections.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetTeamConnectionSettings {
    /// Whether members who are not owners or admins may make connections.
    pub members_may_create: bool,
}

/// The caller's team's settings for custom connections. Left out of the
/// OpenAPI document; the web app types it itself.
pub async fn settings_handler<Service, Authorization>(
    State(state): State<CustomConnectionsRouterState<Service, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
) -> Result<Json<TeamConnectionSettings>, CustomConnectionsApiError>
where
    Service: ConnectionService,
    Authorization: MacroAuthorizationService,
{
    let person = session_person(&user)?;
    Ok(Json(state.service.team_settings(&person).await?))
}

/// Let members of the caller's team make connections, or stop them; owners
/// and admins, from their own session.
pub async fn set_settings_handler<Service, Authorization>(
    State(state): State<CustomConnectionsRouterState<Service, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Json(request): Json<SetTeamConnectionSettings>,
) -> Result<Json<TeamConnectionSettings>, CustomConnectionsApiError>
where
    Service: ConnectionService,
    Authorization: MacroAuthorizationService,
{
    let person = session_person(&user)?;
    Ok(Json(
        state
            .service
            .set_members_may_create(&person, request.members_may_create)
            .await?,
    ))
}

/// The routes, to nest at `/custom-connections`.
pub fn custom_connections_router<Service, Authorization, RouterState>(
    state: CustomConnectionsRouterState<Service, Authorization>,
) -> Router<RouterState>
where
    Service: ConnectionService,
    Authorization: MacroAuthorizationService,
    RouterState: Send + Sync + 'static,
{
    Router::new()
        .route(
            "/",
            get(list_handler::<Service, Authorization>)
                .post(create_handler::<Service, Authorization>),
        )
        .route(
            "/settings",
            get(settings_handler::<Service, Authorization>)
                .put(set_settings_handler::<Service, Authorization>),
        )
        .route(
            "/{id}",
            get(get_handler::<Service, Authorization>)
                .delete(delete_handler::<Service, Authorization>),
        )
        .route(
            "/{id}/secrets",
            put(replace_secrets_handler::<Service, Authorization>),
        )
        .route("/{id}/test", post(test_handler::<Service, Authorization>))
        .route(
            "/{id}/access",
            put(confirm_access_handler::<Service, Authorization>),
        )
        .route(
            "/{id}/sign-in",
            put(change_sign_in_handler::<Service, Authorization>),
        )
        .with_state(state)
}

/// The endpoints, for the host's OpenAPI document.
#[derive(OpenApi)]
#[openapi(paths(
    create_handler,
    list_handler,
    get_handler,
    replace_secrets_handler,
    test_handler,
    confirm_access_handler,
    change_sign_in_handler,
    delete_handler
))]
pub struct CustomConnectionsApi;
