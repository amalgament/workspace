//! Sharing a custom MCP server with the owner's team: the owner shares,
//! lists and revokes grants and reads who used the server; a grantee lists
//! what is shared with them, hides or shows one, and reads their own uses.
//! Sharing and revoking over HTTP are consent, so only a person in their own
//! session may do them (never an agent, an API or MCP token, or a code
//! run). A grantee is never shown a server's URL. See the crate's
//! `SECURITY.md`.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use chrono::{DateTime, Utc};
use macro_authorization::{
    CredentialOrigin, MacroAuthorizationExtractor, MacroAuthorizationService, UserOrInternal,
};
use macro_user_id::cowlike::CowLike;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::{McpHandlerErr, McpRouterState};
use crate::domain::models::{
    MacroUserIdStr, ServerShare, ServerShareUse, ShareGrantee, ShareMode, SharedServer,
    SharedServerKey, UseOutcome,
};
use crate::domain::ports::{McpServerStore, OAuthClient, ServerShares};
use crate::domain::service::sharing::{
    ShareError, USE_LOG_LIMIT, revoke_share, server_shares, set_hidden, share_server, shared_with,
};

/// Set by the code-mode runtime on every request a program makes.
const CODE_EXECUTION_HEADER: &str = "x-macro-code-execution";

impl From<ShareError> for McpHandlerErr {
    fn from(err: ShareError) -> Self {
        match err {
            ShareError::NotAdded | ShareError::NotFound => McpHandlerErr::NotFound,
            err @ (ShareError::NoTeam
            | ShareError::StaffSeat
            | ShareError::NotTeamMember
            | ShareError::Yourself
            | ShareError::ModeNotForServers) => McpHandlerErr::Forbidden(err.to_string()),
            err @ ShareError::Unavailable(_) => McpHandlerErr::Unavailable(err.to_string()),
            ShareError::Internal(error) => McpHandlerErr::Internal(error),
        }
    }
}

/// Who a share reaches, tagged by `kind`.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServerShareGranteeBody {
    /// Everyone on the owner's team.
    Team,
    /// One member of the owner's team.
    Member {
        /// The member's user id.
        user_id: String,
    },
}

impl From<&ShareGrantee> for ServerShareGranteeBody {
    fn from(grantee: &ShareGrantee) -> Self {
        match grantee {
            ShareGrantee::Team => Self::Team,
            ShareGrantee::Member(member) => Self::Member {
                user_id: member.to_string(),
            },
        }
    }
}

fn default_mode() -> ShareMode {
    ShareMode::ReadOnly
}

/// Share a custom MCP server.
#[derive(Debug, Deserialize, ToSchema)]
pub struct ShareServerRequest {
    /// The URL of the caller's server.
    pub url: String,
    /// Who it reaches.
    pub grantee: ServerShareGranteeBody,
    /// What they may do; view only when left out.
    #[serde(default = "default_mode")]
    pub mode: ShareMode,
}

/// A live grant on one of the caller's servers.
#[derive(Debug, Serialize, ToSchema)]
pub struct ServerShareResponse {
    /// The grant's id, for revoking it.
    pub id: Uuid,
    /// The server's URL (the caller's own).
    pub url: String,
    /// Who it reaches.
    pub grantee: ServerShareGranteeBody,
    /// What it allows.
    pub mode: ShareMode,
    /// When it was made.
    pub created_at: DateTime<Utc>,
}

impl From<&ServerShare> for ServerShareResponse {
    fn from(share: &ServerShare) -> Self {
        Self {
            id: share.id,
            url: share.server_url.clone(),
            grantee: (&share.grantee).into(),
            mode: share.mode,
            created_at: share.created_at,
        }
    }
}

/// A server someone shared with the caller. Never its URL or anything of
/// the owner's sign-in.
#[derive(Debug, Serialize, ToSchema)]
pub struct SharedServerResponse {
    /// What the caller names it by, to hide or show it.
    pub key: String,
    /// Who shared it (and whose sign-in calls run with).
    pub owner_id: String,
    /// The server's display name.
    pub server_name: String,
    /// What the caller may do with it.
    pub mode: ShareMode,
    /// Whether the caller hid it from their own tools.
    pub hidden: bool,
}

impl From<&SharedServer> for SharedServerResponse {
    fn from(shared: &SharedServer) -> Self {
        Self {
            key: shared.key().to_string(),
            owner_id: shared.server.user_id.to_string(),
            server_name: shared.server.server_name.clone(),
            mode: shared.mode,
            hidden: shared.hidden,
        }
    }
}

/// One use of a server through a share. Never the call's content, and
/// never the server's URL.
#[derive(Debug, Serialize, ToSchema)]
pub struct ServerShareUseResponse {
    /// The key of the grant used (as the shared-with-me listing names the
    /// server); empty for a refused call no grant matched. Never derived
    /// from the server's URL.
    pub key: String,
    /// Whose server.
    pub owner_id: String,
    /// Who used it.
    pub grantee_id: String,
    /// The tool called.
    pub tool: String,
    /// How it ended.
    pub outcome: UseOutcome,
    /// When.
    pub used_at: DateTime<Utc>,
}

impl From<&ServerShareUse> for ServerShareUseResponse {
    fn from(used: &ServerShareUse) -> Self {
        Self {
            key: used
                .share_id
                .map(|share| SharedServerKey::for_share(share).to_string())
                .unwrap_or_default(),
            owner_id: used.owner_id.to_string(),
            grantee_id: used.grantee_id.to_string(),
            tool: used.tool.clone(),
            outcome: used.outcome,
            used_at: used.used_at,
        }
    }
}

/// The caller's server a request names; every server when left out.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ServerSharesParams {
    /// The URL of the caller's server.
    pub url: Option<String>,
}

/// The caller's server a request names.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ServerUsesParams {
    /// The URL of the caller's server.
    pub url: String,
}

/// Hide a shared server from the caller's own tools, or show it again.
#[derive(Debug, Deserialize, ToSchema)]
pub struct HideSharedServerRequest {
    /// The shared server's key.
    pub key: String,
    /// True to hide it, false to show it again.
    pub hidden: bool,
}

/// Whether the caller is a person in their own session, not automation.
fn person<Auth: MacroAuthorizationService>(
    authorization: &MacroAuthorizationExtractor<Auth, UserOrInternal>,
    headers: &HeaderMap,
) -> Result<(), McpHandlerErr> {
    let user = &authorization.authorization.user;
    if user.origin == CredentialOrigin::Session
        && user.agent_id.is_none()
        && !headers.contains_key(CODE_EXECUTION_HEADER)
    {
        Ok(())
    } else {
        Err(McpHandlerErr::NotAPerson)
    }
}

fn member_id(user_id: &str) -> Result<MacroUserIdStr<'static>, McpHandlerErr> {
    MacroUserIdStr::parse_from_str(user_id)
        .map(CowLike::into_owned)
        .map_err(|_| McpHandlerErr::InvalidRequest("that is not a user id".into()))
}

#[utoipa::path(
    get,
    path = "/mcp/servers/shares",
    tag = "mcp",
    operation_id = "list_mcp_server_shares",
    params(ServerSharesParams),
    responses(
        (status = 200, body = Vec<ServerShareResponse>),
        (status = 401, body = String),
        (status = 500, body = model_error_response::ErrorResponse),
    )
)]
/// Who the caller's custom servers are shared with now.
#[tracing::instrument(skip_all, err)]
pub async fn list_shares<S, O, Auth>(
    State(state): State<McpRouterState<S, O, Auth>>,
    authorization: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    Query(params): Query<ServerSharesParams>,
) -> Result<Json<Vec<ServerShareResponse>>, McpHandlerErr>
where
    S: McpServerStore + ServerShares,
    O: OAuthClient,
    Auth: MacroAuthorizationService,
    anyhow::Error: From<S::Err>,
{
    let owner = &authorization.authorization.user.macro_user_id;
    let shares = server_shares(
        state.store.as_ref(),
        state.support_roles.as_ref(),
        owner,
        params.url.as_deref(),
    )
    .await?;
    Ok(Json(shares.iter().map(Into::into).collect()))
}

#[utoipa::path(
    post,
    path = "/mcp/servers/shares",
    tag = "mcp",
    operation_id = "share_mcp_server",
    request_body = ShareServerRequest,
    responses(
        (status = 200, body = ServerShareResponse),
        (status = 403, body = model_error_response::ErrorResponse),
        (status = 404, body = model_error_response::ErrorResponse),
    )
)]
/// Share one of the caller's custom servers with their team or one member
/// of it, replacing a grant to the same grantee. Only the person, in their
/// own session.
#[tracing::instrument(skip_all, err, fields(mode = ?body.mode))]
pub async fn create_share<S, O, Auth>(
    State(state): State<McpRouterState<S, O, Auth>>,
    authorization: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    headers: HeaderMap,
    Json(body): Json<ShareServerRequest>,
) -> Result<Json<ServerShareResponse>, McpHandlerErr>
where
    S: McpServerStore + ServerShares,
    O: OAuthClient,
    Auth: MacroAuthorizationService,
    anyhow::Error: From<S::Err>,
{
    person(&authorization, &headers)?;
    let owner = &authorization.authorization.user.macro_user_id;
    let grantee = match &body.grantee {
        ServerShareGranteeBody::Team => ShareGrantee::Team,
        ServerShareGranteeBody::Member { user_id } => ShareGrantee::Member(member_id(user_id)?),
    };
    let share = share_server(
        state.store.as_ref(),
        state.support_roles.as_ref(),
        owner,
        &body.url,
        grantee,
        body.mode,
        Utc::now(),
    )
    .await?;
    Ok(Json((&share).into()))
}

#[utoipa::path(
    delete,
    path = "/mcp/servers/shares/{id}",
    tag = "mcp",
    operation_id = "revoke_mcp_server_share",
    params(("id" = Uuid, Path)),
    responses(
        (status = 204),
        (status = 403, body = model_error_response::ErrorResponse),
        (status = 404, body = model_error_response::ErrorResponse),
    )
)]
/// Revoke one of the caller's grants; the next call through it is refused.
/// Only the person, in their own session.
#[tracing::instrument(skip_all, err, fields(share_id = %id))]
pub async fn delete_share<S, O, Auth>(
    State(state): State<McpRouterState<S, O, Auth>>,
    authorization: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, McpHandlerErr>
where
    S: McpServerStore + ServerShares,
    O: OAuthClient,
    Auth: MacroAuthorizationService,
{
    person(&authorization, &headers)?;
    let owner = &authorization.authorization.user.macro_user_id;
    revoke_share(state.store.as_ref(), owner, id, Utc::now()).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/mcp/servers/share-uses",
    tag = "mcp",
    operation_id = "list_mcp_server_share_uses",
    params(ServerUsesParams),
    responses(
        (status = 200, body = Vec<ServerShareUseResponse>),
        (status = 401, body = String),
        (status = 500, body = model_error_response::ErrorResponse),
    )
)]
/// Who used the caller's server through a share, newest first.
#[tracing::instrument(skip_all, err)]
pub async fn list_server_uses<S, O, Auth>(
    State(state): State<McpRouterState<S, O, Auth>>,
    authorization: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    Query(params): Query<ServerUsesParams>,
) -> Result<Json<Vec<ServerShareUseResponse>>, McpHandlerErr>
where
    S: McpServerStore + ServerShares,
    O: OAuthClient,
    Auth: MacroAuthorizationService,
{
    let owner = &authorization.authorization.user.macro_user_id;
    let uses = state
        .store
        .uses_of(owner, &params.url, USE_LOG_LIMIT)
        .await?;
    Ok(Json(uses.iter().map(Into::into).collect()))
}

#[utoipa::path(
    get,
    path = "/mcp/servers/shared-with-me",
    tag = "mcp",
    operation_id = "list_mcp_servers_shared_with_me",
    responses(
        (status = 200, body = Vec<SharedServerResponse>),
        (status = 401, body = String),
        (status = 500, body = model_error_response::ErrorResponse),
    )
)]
/// The custom servers teammates shared with the caller, hidden ones
/// included.
#[tracing::instrument(skip_all, err)]
pub async fn list_shared_with_me<S, O, Auth>(
    State(state): State<McpRouterState<S, O, Auth>>,
    authorization: MacroAuthorizationExtractor<Auth, UserOrInternal>,
) -> Result<Json<Vec<SharedServerResponse>>, McpHandlerErr>
where
    S: McpServerStore + ServerShares,
    O: OAuthClient,
    Auth: MacroAuthorizationService,
    anyhow::Error: From<S::Err>,
{
    let grantee = &authorization.authorization.user.macro_user_id;
    let shared = shared_with(state.store.as_ref(), state.support_roles.as_ref(), grantee).await?;
    Ok(Json(shared.iter().map(Into::into).collect()))
}

#[utoipa::path(
    post,
    path = "/mcp/servers/shared-with-me/hidden",
    tag = "mcp",
    operation_id = "hide_mcp_server_shared_with_me",
    request_body = HideSharedServerRequest,
    responses(
        (status = 204),
        (status = 400, body = model_error_response::ErrorResponse),
        (status = 404, body = model_error_response::ErrorResponse),
    )
)]
/// Hide a server shared with the caller from their own tools, or show it
/// again. It stays shared; nobody else is affected.
#[tracing::instrument(skip_all, err, fields(hidden = body.hidden))]
pub async fn hide_shared_with_me<S, O, Auth>(
    State(state): State<McpRouterState<S, O, Auth>>,
    authorization: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    Json(body): Json<HideSharedServerRequest>,
) -> Result<StatusCode, McpHandlerErr>
where
    S: McpServerStore + ServerShares,
    O: OAuthClient,
    Auth: MacroAuthorizationService,
    anyhow::Error: From<S::Err>,
{
    let grantee = &authorization.authorization.user.macro_user_id;
    let key = SharedServerKey::parse(&body.key)
        .ok_or_else(|| McpHandlerErr::InvalidRequest("that is not a shared server".into()))?;
    set_hidden(
        state.store.as_ref(),
        state.support_roles.as_ref(),
        grantee,
        &key,
        body.hidden,
        Utc::now(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/mcp/servers/shared-with-me/uses",
    tag = "mcp",
    operation_id = "list_mcp_server_my_share_uses",
    responses(
        (status = 200, body = Vec<ServerShareUseResponse>),
        (status = 401, body = String),
        (status = 500, body = model_error_response::ErrorResponse),
    )
)]
/// The caller's own uses of servers shared with them, newest first.
#[tracing::instrument(skip_all, err)]
pub async fn list_my_uses<S, O, Auth>(
    State(state): State<McpRouterState<S, O, Auth>>,
    authorization: MacroAuthorizationExtractor<Auth, UserOrInternal>,
) -> Result<Json<Vec<ServerShareUseResponse>>, McpHandlerErr>
where
    S: McpServerStore + ServerShares,
    O: OAuthClient,
    Auth: MacroAuthorizationService,
{
    let grantee = &authorization.authorization.user.macro_user_id;
    let uses = state.store.uses_by(grantee, USE_LOG_LIMIT).await?;
    Ok(Json(uses.iter().map(Into::into).collect()))
}
