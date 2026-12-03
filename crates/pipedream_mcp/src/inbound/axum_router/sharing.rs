//! Sharing a connection with the owner's team: the owner shares, lists and
//! revokes grants and reads who used the connection; a grantee lists what
//! is shared with them and their own uses. Sharing and revoking are consent,
//! so only a person in their own session may do them (never an agent, an API
//! or MCP token, or a code run). See the crate's `SECURITY.md`.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use chrono::{DateTime, Utc};
use macro_authorization::{MacroAuthorizationExtractor, MacroAuthorizationService, UserOrInternal};
use macro_user_id::cowlike::CowLike;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::{PipedreamHandlerErr, PipedreamRouterState, intents::is_person};
use crate::domain::models::{
    ConnectionShare, MacroUserIdStr, ShareGrantee, ShareMode, ShareUse, SharedConnection,
    UseOutcome,
};
use crate::domain::ports::{ConnectionShares, ConnectionStore};
use crate::domain::service::sharing::{
    ShareError, USE_LOG_LIMIT, connection_shares, revoke_share, share_connection, share_for_routines,
    shared_with,
};

impl From<ShareError> for PipedreamHandlerErr {
    fn from(err: ShareError) -> Self {
        match err {
            ShareError::NotConnected | ShareError::NotFound => PipedreamHandlerErr::NotFound,
            err @ ShareError::NoDrafts => PipedreamHandlerErr::BadRequest(err.to_string()),
            err @ (ShareError::NoTeam
            | ShareError::StaffSeat
            | ShareError::NotTeamMember
            | ShareError::Yourself) => PipedreamHandlerErr::Forbidden(err.to_string()),
            err @ ShareError::Unavailable(_) => PipedreamHandlerErr::Unavailable(err.to_string()),
            ShareError::Internal(error) => PipedreamHandlerErr::Internal(error),
        }
    }
}

/// Who a share reaches, tagged by `kind`.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ShareGranteeBody {
    /// Everyone on the owner's team.
    Team,
    /// One member of the owner's team.
    Member {
        /// The member's user id.
        user_id: String,
    },
}

impl From<&ShareGrantee> for ShareGranteeBody {
    fn from(grantee: &ShareGrantee) -> Self {
        match grantee {
            ShareGrantee::Team => Self::Team,
            ShareGrantee::Member(member) => Self::Member {
                user_id: member.to_string(),
            },
        }
    }
}

/// Share a connection.
#[derive(Debug, Deserialize, ToSchema)]
pub struct ShareConnectionRequest {
    /// The app of the caller's connection.
    pub app_slug: String,
    /// Who it reaches.
    pub grantee: ShareGranteeBody,
    /// What they may do. `routine_drafts` lets the grantee's routines (the
    /// team's, or one member's) create drafts in the caller's mailbox, and
    /// nothing else.
    pub mode: ShareMode,
    /// With `routine_drafts`, the one routine it reaches; omit for every
    /// routine of the grantee. Ignored for the other modes.
    #[serde(default)]
    pub routine_id: Option<Uuid>,
}

/// A live grant on the caller's connection.
#[derive(Debug, Serialize, ToSchema)]
pub struct ConnectionShareResponse {
    /// The grant's id, for revoking it.
    pub id: Uuid,
    /// The app.
    pub app_slug: String,
    /// Who it reaches.
    pub grantee: ShareGranteeBody,
    /// What it allows.
    pub mode: ShareMode,
    /// For a `routine_drafts` grant, the one routine it reaches.
    pub routine_id: Option<Uuid>,
    /// When it was made.
    pub created_at: DateTime<Utc>,
}

impl From<&ConnectionShare> for ConnectionShareResponse {
    fn from(share: &ConnectionShare) -> Self {
        Self {
            id: share.id,
            app_slug: share.app_slug.clone(),
            grantee: (&share.grantee).into(),
            mode: share.mode,
            routine_id: share.routine_id,
            created_at: share.created_at,
        }
    }
}

/// A connection someone shared with the caller.
#[derive(Debug, Serialize, ToSchema)]
pub struct SharedConnectionResponse {
    /// Who shared it (and whose account calls run on).
    pub owner_id: String,
    /// The app.
    pub app_slug: String,
    /// The connection's display name.
    pub server_name: String,
    /// What the caller may do with it.
    pub mode: ShareMode,
}

impl From<&SharedConnection> for SharedConnectionResponse {
    fn from(shared: &SharedConnection) -> Self {
        Self {
            owner_id: shared.connection.user_id.to_string(),
            app_slug: shared.connection.app_slug.clone(),
            server_name: shared.connection.server_name.clone(),
            mode: shared.mode,
        }
    }
}

/// One use of a connection through a share. Never the call's content.
#[derive(Debug, Serialize, ToSchema)]
pub struct ShareUseResponse {
    /// Whose connection.
    pub owner_id: String,
    /// The app.
    pub app_slug: String,
    /// Who used it.
    pub grantee_id: String,
    /// The provider action called.
    pub tool: String,
    /// How it ended.
    pub outcome: UseOutcome,
    /// When.
    pub used_at: DateTime<Utc>,
}

impl From<&ShareUse> for ShareUseResponse {
    fn from(used: &ShareUse) -> Self {
        Self {
            owner_id: used.owner_id.to_string(),
            app_slug: used.app_slug.clone(),
            grantee_id: used.grantee_id.to_string(),
            tool: used.tool.clone(),
            outcome: used.outcome,
            used_at: used.used_at,
        }
    }
}

/// The caller's connection a request names.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ConnectionParams {
    /// The app of the caller's connection.
    pub app_slug: String,
}

fn person<Auth: MacroAuthorizationService>(
    authorization: &MacroAuthorizationExtractor<Auth, UserOrInternal>,
    headers: &HeaderMap,
) -> Result<(), PipedreamHandlerErr> {
    let user = &authorization.authorization.user;
    if is_person(&user.origin, user.agent_id.is_some(), headers) {
        Ok(())
    } else {
        Err(PipedreamHandlerErr::NotAPerson)
    }
}

fn member_id(user_id: &str) -> Result<MacroUserIdStr<'static>, PipedreamHandlerErr> {
    MacroUserIdStr::parse_from_str(user_id)
        .map(CowLike::into_owned)
        .map_err(|_| PipedreamHandlerErr::BadRequest("that is not a user id".into()))
}

#[utoipa::path(
    get,
    path = "/pipedream/mcp/connections/shares",
    tag = "pipedream-mcp",
    operation_id = "list_pipedream_mcp_connection_shares",
    params(ConnectionParams),
    responses(
        (status = 200, body = Vec<ConnectionShareResponse>),
        (status = 401, body = String),
        (status = 500, body = model_error_response::ErrorResponse),
    )
)]
/// Who the caller's connection to an app is shared with now.
#[tracing::instrument(skip_all, err, fields(app = %params.app_slug))]
pub async fn list_shares<S, P, Auth>(
    State(state): State<PipedreamRouterState<S, P, Auth>>,
    authorization: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    Query(params): Query<ConnectionParams>,
) -> Result<Json<Vec<ConnectionShareResponse>>, PipedreamHandlerErr>
where
    S: ConnectionStore + ConnectionShares,
    Auth: MacroAuthorizationService,
    anyhow::Error: From<S::Err>,
{
    let owner = &authorization.authorization.user.macro_user_id;
    let shares = connection_shares(
        state.store.as_ref(),
        state.support_roles.as_ref(),
        owner,
        &params.app_slug,
    )
    .await?;
    Ok(Json(shares.iter().map(Into::into).collect()))
}

#[utoipa::path(
    post,
    path = "/pipedream/mcp/connections/shares",
    tag = "pipedream-mcp",
    operation_id = "share_pipedream_mcp_connection",
    request_body = ShareConnectionRequest,
    responses(
        (status = 200, body = ConnectionShareResponse),
        (status = 403, body = model_error_response::ErrorResponse),
        (status = 404, body = model_error_response::ErrorResponse),
    )
)]
/// Share the caller's connection with their team or one member of it,
/// replacing a grant to the same grantee. Only the person, in their own
/// session.
#[tracing::instrument(skip_all, err, fields(app = %body.app_slug, mode = ?body.mode))]
pub async fn create_share<S, P, Auth>(
    State(state): State<PipedreamRouterState<S, P, Auth>>,
    authorization: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    headers: HeaderMap,
    Json(body): Json<ShareConnectionRequest>,
) -> Result<Json<ConnectionShareResponse>, PipedreamHandlerErr>
where
    S: ConnectionStore + ConnectionShares,
    Auth: MacroAuthorizationService,
    anyhow::Error: From<S::Err>,
{
    person(&authorization, &headers)?;
    let owner = &authorization.authorization.user.macro_user_id;
    let grantee = match &body.grantee {
        ShareGranteeBody::Team => ShareGrantee::Team,
        ShareGranteeBody::Member { user_id } => ShareGrantee::Member(member_id(user_id)?),
    };
    let share = if body.mode == ShareMode::RoutineDrafts {
        share_for_routines(
            state.store.as_ref(),
            state.support_roles.as_ref(),
            owner,
            &body.app_slug,
            grantee,
            body.routine_id,
            Utc::now(),
        )
        .await?
    } else {
        share_connection(
            state.store.as_ref(),
            state.support_roles.as_ref(),
            owner,
            &body.app_slug,
            grantee,
            body.mode,
            Utc::now(),
        )
        .await?
    };
    Ok(Json((&share).into()))
}

#[utoipa::path(
    delete,
    path = "/pipedream/mcp/connections/shares/{id}",
    tag = "pipedream-mcp",
    operation_id = "revoke_pipedream_mcp_connection_share",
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
pub async fn delete_share<S, P, Auth>(
    State(state): State<PipedreamRouterState<S, P, Auth>>,
    authorization: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, PipedreamHandlerErr>
where
    S: ConnectionShares,
    Auth: MacroAuthorizationService,
{
    person(&authorization, &headers)?;
    let owner = &authorization.authorization.user.macro_user_id;
    revoke_share(state.store.as_ref(), owner, id, Utc::now()).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/pipedream/mcp/connections/share-uses",
    tag = "pipedream-mcp",
    operation_id = "list_pipedream_mcp_connection_share_uses",
    params(ConnectionParams),
    responses(
        (status = 200, body = Vec<ShareUseResponse>),
        (status = 401, body = String),
        (status = 500, body = model_error_response::ErrorResponse),
    )
)]
/// Who used the caller's connection through a share, newest first.
#[tracing::instrument(skip_all, err, fields(app = %params.app_slug))]
pub async fn list_connection_uses<S, P, Auth>(
    State(state): State<PipedreamRouterState<S, P, Auth>>,
    authorization: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    Query(params): Query<ConnectionParams>,
) -> Result<Json<Vec<ShareUseResponse>>, PipedreamHandlerErr>
where
    S: ConnectionShares,
    Auth: MacroAuthorizationService,
{
    let owner = &authorization.authorization.user.macro_user_id;
    let uses = state
        .store
        .uses_of(owner, &params.app_slug, USE_LOG_LIMIT)
        .await?;
    Ok(Json(uses.iter().map(Into::into).collect()))
}

#[utoipa::path(
    get,
    path = "/pipedream/mcp/shared-with-me",
    tag = "pipedream-mcp",
    operation_id = "list_pipedream_mcp_shared_with_me",
    responses(
        (status = 200, body = Vec<SharedConnectionResponse>),
        (status = 401, body = String),
        (status = 500, body = model_error_response::ErrorResponse),
    )
)]
/// The connections teammates shared with the caller that their AI uses:
/// one per app, none for an app the caller connected themselves.
#[tracing::instrument(skip_all, err)]
pub async fn list_shared_with_me<S, P, Auth>(
    State(state): State<PipedreamRouterState<S, P, Auth>>,
    authorization: MacroAuthorizationExtractor<Auth, UserOrInternal>,
) -> Result<Json<Vec<SharedConnectionResponse>>, PipedreamHandlerErr>
where
    S: ConnectionStore + ConnectionShares,
    Auth: MacroAuthorizationService,
    anyhow::Error: From<S::Err>,
{
    let grantee = &authorization.authorization.user.macro_user_id;
    let shared = shared_with(state.store.as_ref(), state.support_roles.as_ref(), grantee).await?;
    Ok(Json(shared.iter().map(Into::into).collect()))
}

#[utoipa::path(
    get,
    path = "/pipedream/mcp/shared-with-me/uses",
    tag = "pipedream-mcp",
    operation_id = "list_pipedream_mcp_my_share_uses",
    responses(
        (status = 200, body = Vec<ShareUseResponse>),
        (status = 401, body = String),
        (status = 500, body = model_error_response::ErrorResponse),
    )
)]
/// The caller's own uses of connections shared with them, newest first.
#[tracing::instrument(skip_all, err)]
pub async fn list_my_uses<S, P, Auth>(
    State(state): State<PipedreamRouterState<S, P, Auth>>,
    authorization: MacroAuthorizationExtractor<Auth, UserOrInternal>,
) -> Result<Json<Vec<ShareUseResponse>>, PipedreamHandlerErr>
where
    S: ConnectionShares,
    Auth: MacroAuthorizationService,
{
    let grantee = &authorization.authorization.user.macro_user_id;
    let uses = state.store.uses_by(grantee, USE_LOG_LIMIT).await?;
    Ok(Json(uses.iter().map(Into::into).collect()))
}
