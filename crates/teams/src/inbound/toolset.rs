//! Toolset inbound adapter for teams.

mod access_review;
mod invite_outside_team_member;
mod invite_team_member;
mod list_team_members;
mod make_team_admin;
mod remove_member;
mod set_member_role;
mod turn_on_domain_auto_join;
mod update_team_settings;

#[cfg(test)]
mod test;

use crate::domain::{
    team_admin::{AccessChangeKind, TeamAdminError, TeamAdminService},
    team_repo::TeamMembersService,
};
use ai_toolset::{AsyncToolCollection, RequestContext, ToolCallError};
use entity_access::domain::{
    models::{
        AccessError, AdminTeamRole, Entity, EntityAccessReceipt, EntityPermission, EntityType,
    },
    ports::EntityAccessService,
};
use list_team_members::ListTeamMembers;
use std::sync::Arc;

pub use access_review::{AccessChangeLinkResponse, GatedTeamChange, SettingsLink};
pub use invite_outside_team_member::InviteOutsideTeamMember;
pub use invite_team_member::{InviteTeamMember, InviteTeamMemberResponse};
pub use make_team_admin::MakeTeamAdmin;
pub use remove_member::{RemoveMember, RemoveMemberResponse};
pub use set_member_role::{SetMemberRole, SetMemberRoleResponse, ToolAssignableRole};
pub use turn_on_domain_auto_join::TurnOnDomainAutoJoin;
pub use update_team_settings::{UpdateTeamSettings, UpdateTeamSettingsResponse};

/// Service context for team AI tools.
pub struct TeamToolContext<TSvc, ESvc>
where
    TSvc: TeamMembersService,
    ESvc: EntityAccessService,
{
    /// The team service used to read team membership data.
    pub service: Arc<TSvc>,
    /// The entity access service used to resolve the caller's team membership.
    pub entity_access_service: Arc<ESvc>,
}

impl<TSvc, ESvc> Clone for TeamToolContext<TSvc, ESvc>
where
    TSvc: TeamMembersService,
    ESvc: EntityAccessService,
{
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            entity_access_service: self.entity_access_service.clone(),
        }
    }
}

impl<TSvc, ESvc> TeamToolContext<TSvc, ESvc>
where
    TSvc: TeamMembersService,
    ESvc: EntityAccessService,
{
    /// Create a new team tool context.
    pub fn new(service: TSvc, entity_access_service: ESvc) -> Self {
        Self {
            service: Arc::new(service),
            entity_access_service: Arc::new(entity_access_service),
        }
    }
}

/// Create a team toolset.
pub fn team_toolset<TSvc, ESvc>() -> AsyncToolCollection<TeamToolContext<TSvc, ESvc>>
where
    TSvc: TeamMembersService,
    ESvc: EntityAccessService,
{
    AsyncToolCollection::new().add_tool::<ListTeamMembers, TeamToolContext<TSvc, ESvc>>()
}

/// Service context for the team admin tools.
pub struct TeamAdminToolContext<ASvc, ESvc>
where
    ASvc: TeamAdminService,
    ESvc: EntityAccessService,
{
    /// Team administration, with its guards.
    pub service: Arc<ASvc>,
    /// Resolves the caller's team and role.
    pub entity_access_service: Arc<ESvc>,
    /// The web app's team members settings page, where a person applies a
    /// change an agent proposed.
    pub settings_url: String,
    /// The team's say over custom connections, kept by the custom
    /// connections service; `None` where the host has none.
    pub custom_connections: Option<Arc<dyn CustomConnectionPolicy>>,
}

/// Whether members of a team may make custom connections, as the custom
/// connections service keeps it (owner decision 2026-11-28: anyone may,
/// and admins can limit it). Object-safe (`Arc<dyn>`) so the composition root adapts that
/// service without this crate depending on it.
#[async_trait::async_trait]
pub trait CustomConnectionPolicy: Send + Sync + 'static {
    /// Let `user`'s team's members make custom connections, or stop them,
    /// as an owner or admin; answers the setting now. The error text is
    /// safe to show.
    async fn set_members_may_create(
        &self,
        user: &macro_user_id::user_id::MacroUserIdStr<'static>,
        allowed: bool,
    ) -> Result<bool, String>;
}

impl<ASvc, ESvc> Clone for TeamAdminToolContext<ASvc, ESvc>
where
    ASvc: TeamAdminService,
    ESvc: EntityAccessService,
{
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            entity_access_service: self.entity_access_service.clone(),
            settings_url: self.settings_url.clone(),
            custom_connections: self.custom_connections.clone(),
        }
    }
}

/// The team admin tools that apply directly: invites to the team's own
/// domain, demotion to member, renaming, and turning auto-join off. Each
/// refuses a change that grants access and names the tool that asks.
pub fn team_admin_toolset<ASvc, ESvc>() -> AsyncToolCollection<TeamAdminToolContext<ASvc, ESvc>>
where
    ASvc: TeamAdminService,
    ESvc: EntityAccessService,
{
    AsyncToolCollection::new()
        .add_tool::<InviteTeamMember, TeamAdminToolContext<ASvc, ESvc>>()
        .add_tool::<SetMemberRole, TeamAdminToolContext<ASvc, ESvc>>()
        .add_tool::<UpdateTeamSettings, TeamAdminToolContext<ASvc, ESvc>>()
}

/// The changes that grant access, as user tools: the host puts each call to
/// the person, and it applies only when they approve. For hosts that review
/// in the turn.
pub fn team_access_review_toolset<ASvc, ESvc>()
-> AsyncToolCollection<TeamAdminToolContext<ASvc, ESvc>>
where
    ASvc: TeamAdminService,
    ESvc: EntityAccessService,
{
    AsyncToolCollection::new()
        .add_user_tool::<InviteOutsideTeamMember, TeamAdminToolContext<ASvc, ESvc>>()
        .add_user_tool::<MakeTeamAdmin, TeamAdminToolContext<ASvc, ESvc>>()
        .add_user_tool::<TurnOnDomainAutoJoin, TeamAdminToolContext<ASvc, ESvc>>()
        .add_user_tool::<RemoveMember, TeamAdminToolContext<ASvc, ESvc>>()
}

/// The changes that grant access, as links: each call checks the change and
/// returns the team settings page with it filled in, for a person to apply.
/// Nothing is changed. For hosts with no review in the turn.
pub fn team_access_link_toolset<ASvc, ESvc>()
-> AsyncToolCollection<TeamAdminToolContext<ASvc, ESvc>>
where
    ASvc: TeamAdminService,
    ESvc: EntityAccessService,
{
    AsyncToolCollection::new()
        .add_tool::<SettingsLink<InviteOutsideTeamMember>, TeamAdminToolContext<ASvc, ESvc>>()
        .add_tool::<SettingsLink<MakeTeamAdmin>, TeamAdminToolContext<ASvc, ESvc>>()
        .add_tool::<SettingsLink<TurnOnDomainAutoJoin>, TeamAdminToolContext<ASvc, ESvc>>()
        .add_tool::<SettingsLink<RemoveMember>, TeamAdminToolContext<ASvc, ESvc>>()
}

/// What a caller who is not a team owner or admin is told.
const ADMIN_REQUIRED: &str = "only team owners and admins can manage the team";

/// The caller's admin receipt for their team. Refuses a caller with no team
/// or with the member role, as the team settings routes do.
async fn admin_receipt<ESvc>(
    entity_access_service: &ESvc,
    request_context: &RequestContext,
) -> Result<EntityAccessReceipt<AdminTeamRole>, ToolCallError>
where
    ESvc: EntityAccessService,
{
    let team = entity_access_service
        .get_user_team(&request_context.user_id)
        .await
        .map_err(|err| ToolCallError {
            description: "failed to verify team membership".to_string(),
            internal_error: err.into(),
        })?;
    let Some(team) = team else {
        return Err(ToolCallError {
            description: "user is not in a team".to_string(),
            internal_error: anyhow::anyhow!("user is not in a team"),
        });
    };

    EntityAccessReceipt::try_new_authenticated_user(
        request_context.user_id.clone(),
        Entity {
            entity_id: team.team_id.to_string(),
            entity_type: EntityType::Team,
        },
        EntityPermission::TeamRole { role: team.role },
    )
    .map_err(|err| {
        let description = match err {
            AccessError::Unauthorized | AccessError::UnauthorizedWithMessage(_) => ADMIN_REQUIRED,
            AccessError::NotFound(_) => "team not found",
            AccessError::BadRequest(_) => "invalid team membership",
            AccessError::Unavailable(_) | AccessError::Internal(_) => {
                "failed to verify team membership"
            }
        };
        ToolCallError {
            description: description.to_string(),
            internal_error: err.into(),
        }
    })
}

/// The tool that asks a person to approve `kind`.
fn approval_tool(kind: AccessChangeKind) -> &'static str {
    match kind {
        AccessChangeKind::InviteOutsideDomain => "InviteOutsideTeamMember",
        AccessChangeKind::MakeAdmin => "MakeTeamAdmin",
        AccessChangeKind::RemoveMember => "RemoveMember",
        AccessChangeKind::TurnOnAutoJoin => "TurnOnDomainAutoJoin",
    }
}

/// A [`TeamAdminError`] in words the model can act on.
fn team_admin_error(err: TeamAdminError) -> ToolCallError {
    let description = match &err {
        TeamAdminError::Team(_) => "unable to read the team".to_string(),
        TeamAdminError::Write(_) => "the team change failed".to_string(),
        TeamAdminError::NeedsApproval(kind) => format!(
            "{kind} needs a person's approval. Use {}, which asks them.",
            approval_tool(*kind)
        ),
        refusal => refusal.to_string(),
    };
    ToolCallError {
        description,
        internal_error: err.into(),
    }
}
