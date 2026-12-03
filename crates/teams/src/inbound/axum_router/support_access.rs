//! The team's "support may see everything" setting.

use axum::{Json, extract::State};
use entity_access::{
    domain::{
        models::{MemberTeamRole, OwnerTeamRole},
        ports::EntityAccessService,
    },
    inbound::axum_extractors::MacroUserTeamExtractorV2,
};
use macro_authorization::MacroAuthorizationService;
use model_error_response::ErrorResponse;

use crate::domain::team_repo::TeamService;

use super::TeamRouterState;

/// Whether support may see everything the team owns.
#[derive(serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct TeamSupportAccess {
    /// True while a support seat that belongs to listed staff may open and
    /// edit everything the team owns. On by default.
    pub allowed: bool,
}

/// Reads whether support may see everything the caller's team owns. Any
/// member of the team may read it.
#[utoipa::path(
    get,
    path = "/team/support-access",
    operation_id = "get_team_support_access",
    responses(
        (status = 200, body = TeamSupportAccess),
        (status = 401, body = ErrorResponse),
        (status = 403, body = ErrorResponse),
        (status = 404, body = ErrorResponse),
        (status = 500, body = ErrorResponse),
    ),
)]
#[tracing::instrument(skip_all, err)]
pub async fn get_handler<
    T: TeamService,
    Eas: EntityAccessService,
    Auth: MacroAuthorizationService,
>(
    access: MacroUserTeamExtractorV2<MemberTeamRole, Eas, Auth>,
    State(state): State<TeamRouterState<T, Eas, Auth>>,
) -> Result<Json<TeamSupportAccess>, crate::domain::model::TeamError> {
    let allowed = state
        .service
        .team_support_full_access(access.entity_access_receipt)
        .await?;
    Ok(Json(TeamSupportAccess { allowed }))
}

/// Sets whether support may see everything the caller's team owns. Only the
/// team's owner may change it.
#[utoipa::path(
    put,
    path = "/team/support-access",
    operation_id = "set_team_support_access",
    request_body = TeamSupportAccess,
    responses(
        (status = 200, body = TeamSupportAccess),
        (status = 401, body = ErrorResponse),
        (status = 403, body = ErrorResponse),
        (status = 404, body = ErrorResponse),
        (status = 500, body = ErrorResponse),
    ),
)]
#[tracing::instrument(skip_all, err)]
pub async fn put_handler<
    T: TeamService,
    Eas: EntityAccessService,
    Auth: MacroAuthorizationService,
>(
    access: MacroUserTeamExtractorV2<OwnerTeamRole, Eas, Auth>,
    State(state): State<TeamRouterState<T, Eas, Auth>>,
    Json(request): Json<TeamSupportAccess>,
) -> Result<Json<TeamSupportAccess>, crate::domain::model::TeamError> {
    let allowed = state
        .service
        .set_team_support_full_access(access.entity_access_receipt, request.allowed)
        .await?;
    Ok(Json(TeamSupportAccess { allowed }))
}
