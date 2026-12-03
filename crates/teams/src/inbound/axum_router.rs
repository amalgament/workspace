//! Axum router for team endpoints.

/// Create a new team.
pub mod create_team;
/// Delete a team.
pub mod delete_team;
/// Delete a team invite.
pub mod delete_team_invite;
/// Email a new team's domain contacts that it exists.
pub mod domain_notice;
/// Get a team by ID.
pub mod get_team;
/// Get all invites for a team.
pub mod get_team_invites;
/// Get all invites for a user.
pub mod get_user_invites;
/// Get all teams for a user.
pub mod get_user_teams;
/// Read, create, and turn off a team's shareable invite link, and join
/// through it.
pub mod invite_link;
/// Invite users to a team.
pub mod invite_to_team;
/// Join a team via invite.
pub mod join_team;
/// Update a team.
pub mod patch_team;
/// Enable / disable CRM for a team.
pub mod patch_team_crm_settings;
/// Move a team member's seat between paid plans.
pub mod patch_team_member_plan;
/// Extractor ensuring the authenticated user is premium.
pub mod premium_user;
/// Reject a team invitation.
pub mod reject_invitation;
/// Remove a user from a team.
pub mod remove_user_from_team;
/// The team's switch for support full access.
pub mod support_access;
/// Toggle automatic domain joining for a team.
pub mod toggle_auto_join_domain;
/// Toggle whether non-admin members may invite users to a team.
pub mod toggle_non_admin_invites;

#[cfg(test)]
mod test;

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::FromRef,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
};
use entity_access::domain::{
    models::{EntityAccessReceipt, RequiredPermission},
    ports::EntityAccessService,
};
use macro_authorization::{MacroAuthorizationService, MacroAuthorizationState};
use model_error_response::ErrorResponse;

use crate::domain::{
    model::{
        CreateTeamError, CustomerError, DeleteTeamError, InviteUsersToTeamError, JoinTeamError,
        RemoveTeamInviteError, RemoveUserFromTeamError, STAFF_SUPPORT_SEAT_REFUSAL,
        SetTeamMemberPlanError, TeamError, ToggleAutoJoinDomainError,
    },
    team_repo::{TeamInviteLinkService, TeamService},
};

/// Why a team route refused a request that named a team other than the
/// caller's current one.
const NOT_CURRENT_TEAM: &str = "the requested team is not the caller's current team";

/// Whether `expected`, when the caller names one, is the team `receipt` was
/// issued for. Team routes act on the caller's current team, resolved with
/// the caller's role in the same request; naming the team binds the request
/// to it, so a caller who has since moved to another team is refused instead
/// of acting there.
fn is_expected_team<P: RequiredPermission>(
    receipt: &EntityAccessReceipt<P>,
    expected: Option<uuid::Uuid>,
) -> bool {
    expected.is_none_or(|team_id| receipt.entity().entity_id == team_id.to_string())
}

/// The 409 a team route answers when the caller named another team.
fn not_current_team_response() -> Response {
    (
        StatusCode::CONFLICT,
        Json(ErrorResponse {
            message: NOT_CURRENT_TEAM.into(),
        }),
    )
        .into_response()
}

/// Router state containing the team service.
pub struct TeamRouterState<T, Eas, Auth> {
    /// The team service implementation.
    pub service: Arc<T>,
    /// The entity access service.
    pub entity_access_service: Arc<Eas>,
    /// State for request authorization.
    pub authorization_state: MacroAuthorizationState<Auth>,
    /// Amalgament: whether an invite may ask for an agent (`is_agent`). Off
    /// where the deployment has no agent teammates: such an invite is
    /// refused before anything is stored or sent.
    pub agent_invites: bool,
    /// Amalgament: whether `POST /team/invite` sends invites at all. Off
    /// where accounts come only from the identity bridge: people are invited
    /// from the business's account page there, and an address invited here
    /// could not sign up. The route then refuses before anything is stored
    /// or sent.
    pub workspace_invites: bool,
    /// Amalgament: whether a new team may start with its owner's work domain
    /// as its auto-join domain. Off where people cannot sign up on their own
    /// (accounts come only from the identity bridge): nobody can join by
    /// domain there, so a new team gets none, whatever the request asks.
    pub domain_join_on_create: bool,
}

impl<T, Eas, Auth> FromRef<TeamRouterState<T, Eas, Auth>> for Arc<Eas> {
    fn from_ref(state: &TeamRouterState<T, Eas, Auth>) -> Self {
        state.entity_access_service.clone()
    }
}

impl<T, Eas, Auth> FromRef<TeamRouterState<T, Eas, Auth>> for MacroAuthorizationState<Auth> {
    fn from_ref(state: &TeamRouterState<T, Eas, Auth>) -> Self {
        state.authorization_state.clone()
    }
}

// Manual Clone impl so T, Eas, and Auth don't need to be Clone.
impl<T, Eas, Auth> Clone for TeamRouterState<T, Eas, Auth> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            entity_access_service: self.entity_access_service.clone(),
            authorization_state: self.authorization_state.clone(),
            agent_invites: self.agent_invites,
            workspace_invites: self.workspace_invites,
            domain_join_on_create: self.domain_join_on_create,
        }
    }
}

/// Build the teams router with all endpoints.
pub fn teams_router<T, Eas, Auth, S>(state: TeamRouterState<T, Eas, Auth>) -> Router<S>
where
    T: TeamService + TeamInviteLinkService,
    Eas: EntityAccessService,
    Auth: MacroAuthorizationService,
    S: Send + Sync + 'static,
{
    let people_only = axum::middleware::from_fn_with_state(
        state.authorization_state.clone(),
        refuse_programs::<Auth>,
    );
    let outward_people_only = axum::middleware::from_fn_with_state(
        state.authorization_state.clone(),
        refuse_outward_programs::<Auth>,
    );
    Router::new()
        .route("/", post(create_team::handler::<T, Eas, Auth>))
        .route(
            "/join/{team_invite_id}",
            get(join_team::handler::<T, Eas, Auth>),
        )
        .route("/user", get(get_user_teams::handler::<T, Eas, Auth>))
        .route(
            "/user/invites",
            get(get_user_invites::handler::<T, Eas, Auth>),
        )
        .route("/", get(get_team::handler::<T, Eas, Auth>))
        .route(
            "/",
            patch(patch_team::handler::<T, Eas, Auth>).layer(people_only.clone()),
        )
        .route(
            "/",
            delete(delete_team::handler::<T, Eas, Auth>).layer(people_only.clone()),
        )
        .route(
            "/crm",
            patch(patch_team_crm_settings::handler::<T, Eas, Auth>),
        )
        .route(
            "/auto-join-domain/toggle",
            post(toggle_auto_join_domain::handler::<T, Eas, Auth>),
        )
        .route(
            "/non-admin-invites/toggle",
            post(toggle_non_admin_invites::handler::<T, Eas, Auth>),
        )
        .route(
            "/support-access",
            axum::routing::put(support_access::put_handler::<T, Eas, Auth>)
                .layer(people_only.clone())
                .get(support_access::get_handler::<T, Eas, Auth>),
        )
        .route("/invites", get(get_team_invites::handler::<T, Eas, Auth>))
        .route(
            "/invite",
            post(invite_to_team::handler::<T, Eas, Auth>).layer(outward_people_only),
        )
        .route(
            "/invite-link",
            get(invite_link::get_handler::<T, Eas, Auth>)
                .post(invite_link::create_handler::<T, Eas, Auth>)
                .delete(invite_link::delete_handler::<T, Eas, Auth>),
        )
        .route(
            "/invite-link/team",
            post(invite_link::get_team_handler::<T, Eas, Auth>),
        )
        .route(
            "/invite-link/join",
            post(invite_link::join_handler::<T, Eas, Auth>),
        )
        .route(
            "/join/{team_invite_id}",
            delete(reject_invitation::handler::<T, Eas, Auth>),
        )
        .route(
            "/remove/{remove_user_id}",
            delete(remove_user_from_team::handler::<T, Eas, Auth>).layer(people_only),
        )
        .route(
            "/members/{member_user_id}/plan",
            patch(patch_team_member_plan::handler::<T, Eas, Auth>),
        )
        .route(
            "/invite/{team_invite_id}",
            delete(delete_team_invite::handler::<T, Eas, Auth>),
        )
        .with_state(state)
}

/// What a program is told on a team route only a person may use.
const PROGRAM_REFUSAL: &str = "An agent's program cannot change support access, change the team or its members' roles, remove a member or delete the team. Tell the user to do it themselves in the team's settings.";

/// Amalgament: turning support access off, changing the team, removing a
/// member and deleting the team are a person's decisions. A program is
/// refused: a credential signed for an agent or a routine run, the code-mode
/// header, an account manager's key, an agent session's scoped token, or a
/// bot. A credential that does not verify is rejected here, so a failed
/// check cannot let the request through; a request with no credential goes
/// on to the route's own extractor, which rejects it.
async fn refuse_programs<Auth: MacroAuthorizationService>(
    state: axum::extract::State<MacroAuthorizationState<Auth>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    refuse_programs_saying(state, request, next, PROGRAM_REFUSAL, false).await
}

/// [`refuse_programs`] for an invitation, which emails people outside the
/// workspace (owner decision, 2026-11-25): only a person in their own
/// signed-in session sends it, so a user API key or an API token is refused
/// too.
async fn refuse_outward_programs<Auth: MacroAuthorizationService>(
    state: axum::extract::State<MacroAuthorizationState<Auth>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    refuse_programs_saying(
        state,
        request,
        next,
        macro_authorization::PROGRAM_OUTWARD_REFUSAL,
        true,
    )
    .await
}

/// Refuse a program, telling it `refusal`; with `session_only`, refuse every
/// user credential that is not a person's own session too. Anything else
/// goes on.
async fn refuse_programs_saying<Auth: MacroAuthorizationService>(
    axum::extract::State(authorization): axum::extract::State<MacroAuthorizationState<Auth>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
    refusal: &'static str,
    session_only: bool,
) -> Response {
    use axum::extract::FromRequestParts as _;
    let (mut parts, body) = request.into_parts();
    let principal = match macro_authorization::OptionalMacroAuthorizationExtractor::<
        Auth,
        macro_authorization::AnyPrincipal,
    >::from_request_parts(&mut parts, &authorization)
    .await
    {
        Ok(extractor) => extractor.authorization,
        Err(rejection) => return rejection.into_response(),
    };
    let program = match &principal {
        Some(macro_authorization::MacroAuthorization::User(user)) => {
            (session_only && !user.is_human_session())
                || macro_authorization::is_program_run(user.attribution(), &parts.headers)
                || matches!(
                    user.origin,
                    macro_authorization::CredentialOrigin::AccountManager(_)
                        | macro_authorization::CredentialOrigin::ScopedMacroApiJwt
                )
        }
        Some(macro_authorization::MacroAuthorization::Bot(_)) => true,
        _ => parts
            .headers
            .contains_key(macro_authorization::CODE_EXECUTION_HEADER),
    };
    if program {
        tracing::warn!("refused a person-only team change to a program");
        return (
            StatusCode::FORBIDDEN,
            Json(ErrorResponse {
                message: refusal.into(),
            }),
        )
            .into_response();
    }
    next.run(axum::extract::Request::from_parts(parts, body))
        .await
}

// --- Error IntoResponse implementations ---

impl IntoResponse for TeamError {
    fn into_response(self) -> Response {
        match self {
            TeamError::TeamDoesNotExist => (
                StatusCode::NOT_FOUND,
                Json(ErrorResponse {
                    message: "team does not exist".into(),
                }),
            ),
            TeamError::TeamMemberNotFound(_) => (
                StatusCode::NOT_FOUND,
                Json(ErrorResponse {
                    message: self.to_string().into(),
                }),
            ),

            TeamError::TeamInviteDoesNotExist => (
                StatusCode::NOT_FOUND,
                Json(ErrorResponse {
                    message: "team invite does not exist".into(),
                }),
            ),
            TeamError::BadRequest(_) => (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    message: self.to_string().into(),
                }),
            ),
            TeamError::StaffSupportSeat => (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    message: STAFF_SUPPORT_SEAT_REFUSAL.into(),
                }),
            ),
            TeamError::CrmAccessChangesUnavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(ErrorResponse {
                    message: self.to_string().into(),
                }),
            ),
            _ => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    message: "internal server error".into(),
                }),
            ),
        }
        .into_response()
    }
}

impl IntoResponse for ToggleAutoJoinDomainError {
    fn into_response(self) -> Response {
        match self {
            ToggleAutoJoinDomainError::GenericDomainNotAllowed(_) => (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    message: self.to_string().into(),
                }),
            )
                .into_response(),
            ToggleAutoJoinDomainError::TeamError(e) => e.into_response(),
        }
    }
}

impl IntoResponse for CreateTeamError {
    fn into_response(self) -> Response {
        match self {
            CreateTeamError::InvalidTeamName(_) => (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    message: "invalid team name".into(),
                }),
            ),
            CreateTeamError::AlreadyOnTeam => (
                StatusCode::CONFLICT,
                Json(ErrorResponse {
                    message: "you are already on a team; leave it before creating a new one".into(),
                }),
            ),
            CreateTeamError::StorageLayerError(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    message: "unable to create team".into(),
                }),
            ),
        }
        .into_response()
    }
}

impl IntoResponse for DeleteTeamError {
    fn into_response(self) -> Response {
        match self {
            DeleteTeamError::TeamError(_) | DeleteTeamError::StorageLayerError(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    message: "unable to delete team".into(),
                }),
            ),
            DeleteTeamError::RemoveRolesFromUserError(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    message: "invalid roles provided".into(),
                }),
            ),
            DeleteTeamError::CustomerError(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    message: "internal server error".into(),
                }),
            ),
            DeleteTeamError::OwnedEntityCleanup(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    message: "unable to delete the team's content; the team was not deleted".into(),
                }),
            ),
        }
        .into_response()
    }
}

impl IntoResponse for InviteUsersToTeamError {
    fn into_response(self) -> Response {
        match self {
            InviteUsersToTeamError::TooManyEmails => (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    message: "too many invites today; try again tomorrow".into(),
                }),
            ),
            InviteUsersToTeamError::NonAdminInvitesDisabled => (
                StatusCode::FORBIDDEN,
                Json(ErrorResponse {
                    message: "only team admins may invite users to this team".into(),
                }),
            ),
            InviteUsersToTeamError::CustomerError(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    message: "internal server error".into(),
                }),
            ),
            _ => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    message: "unable to invite users to team".into(),
                }),
            ),
        }
        .into_response()
    }
}

impl IntoResponse for JoinTeamError {
    fn into_response(self) -> Response {
        match self {
            JoinTeamError::CustomerError(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    message: "internal server error".into(),
                }),
            ),
            _ => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    message: "unable to join team".into(),
                }),
            ),
        }
        .into_response()
    }
}

impl IntoResponse for RemoveTeamInviteError {
    fn into_response(self) -> Response {
        match self {
            RemoveTeamInviteError::TeamInviteDoesNotExist => (
                StatusCode::NOT_FOUND,
                Json(ErrorResponse {
                    message: "team invite does not exist".into(),
                }),
            ),
            RemoveTeamInviteError::UserNotInTeam => (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    message: "user not in team".into(),
                }),
            ),
            RemoveTeamInviteError::CustomerError(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    message: "internal server error".into(),
                }),
            ),
            _ => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    message: "internal server error".into(),
                }),
            ),
        }
        .into_response()
    }
}

impl IntoResponse for SetTeamMemberPlanError {
    fn into_response(self) -> Response {
        match self {
            SetTeamMemberPlanError::TeamNotPaying => (
                StatusCode::PAYMENT_REQUIRED,
                Json(ErrorResponse {
                    message: "the team has no active subscription".into(),
                }),
            )
                .into_response(),
            SetTeamMemberPlanError::CustomerError(CustomerError::PlanUnavailable(plan)) => (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    message: format!("the {plan} plan is not available").into(),
                }),
            )
                .into_response(),
            SetTeamMemberPlanError::SeatIncluded => (
                StatusCode::CONFLICT,
                Json(ErrorResponse {
                    message: "the member's seat is included and has no paid plan".into(),
                }),
            )
                .into_response(),
            SetTeamMemberPlanError::TeamError(e) => e.into_response(),
            SetTeamMemberPlanError::CustomerError(_)
            | SetTeamMemberPlanError::RolesError(_)
            | SetTeamMemberPlanError::UsageReset(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    message: "internal server error".into(),
                }),
            )
                .into_response(),
        }
    }
}

impl IntoResponse for RemoveUserFromTeamError {
    fn into_response(self) -> Response {
        match self {
            RemoveUserFromTeamError::TeamDoesNotExist => (
                StatusCode::NOT_FOUND,
                Json(ErrorResponse {
                    message: "team does not exist".into(),
                }),
            ),
            RemoveUserFromTeamError::CannotRemoveOwner => (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    message: "cannot remove owner".into(),
                }),
            ),
            RemoveUserFromTeamError::TeamError(TeamError::StaffSupportSeat) => (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    message: STAFF_SUPPORT_SEAT_REFUSAL.into(),
                }),
            ),
            RemoveUserFromTeamError::UserNotInTeam => (
                StatusCode::NOT_FOUND,
                Json(ErrorResponse {
                    message: "user not in team".into(),
                }),
            ),
            RemoveUserFromTeamError::AgentTeammate => (
                StatusCode::CONFLICT,
                Json(ErrorResponse {
                    message: "this member is an agent teammate: remove it from the team's agents (DELETE /team_agents/{id})".into(),
                }),
            ),
            RemoveUserFromTeamError::CustomerError(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    message: "internal server error".into(),
                }),
            ),
            _ => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ErrorResponse {
                    message: "unable to remove user from team".into(),
                }),
            ),
        }
        .into_response()
    }
}
