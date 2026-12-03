//! SetMemberRole tool.

use super::{TeamAdminToolContext, admin_receipt, team_admin_error};
use crate::domain::team_admin::{Approval, AssignableTeamRole, TeamAdminService};
use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolCallError,
    ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use macro_user_id::{cowlike::CowLike, user_id::MacroUserIdStr};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A role the tool can give.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ToolAssignableRole {
    /// Can manage members and team settings.
    Admin,
    /// A regular member.
    Member,
}

impl From<ToolAssignableRole> for AssignableTeamRole {
    fn from(role: ToolAssignableRole) -> Self {
        match role {
            ToolAssignableRole::Admin => AssignableTeamRole::Admin,
            ToolAssignableRole::Member => AssignableTeamRole::Member,
        }
    }
}

/// Response from [`SetMemberRole`].
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetMemberRoleResponse {
    /// The member whose role changed.
    pub user_id: String,
    /// Their role now.
    pub role: ToolAssignableRole,
}

/// Make a team member an admin or a regular member.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "SetMemberRole",
    description = "Change a team member's role. Making someone a regular member applies at once; making someone an admin needs a person's approval, so use MakeTeamAdmin for that. Team owners and admins only. The owner's role cannot be changed. Get user ids from ListTeamMembers."
)]
pub struct SetMemberRole {
    /// The member to change.
    #[schemars(description = "The member's user id from ListTeamMembers.")]
    pub user_id: String,
    /// The role to give.
    #[schemars(description = "The new role: admin or member.")]
    pub role: ToolAssignableRole,
}

impl ToolAnnotated for SetMemberRole {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::destructive("Set team member role").with_idempotent();
}

#[async_trait]
impl<ASvc, ESvc> AsyncTool<TeamAdminToolContext<ASvc, ESvc>> for SetMemberRole
where
    ASvc: TeamAdminService,
    ESvc: EntityAccessService,
{
    type Output = SetMemberRoleResponse;

    #[tracing::instrument(skip_all, fields(user_id=?request_context.user_id), err)]
    async fn call(
        &self,
        service_context: ServiceContext<TeamAdminToolContext<ASvc, ESvc>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        let member = parse_member_id(&self.user_id)?;
        let receipt =
            admin_receipt(&*service_context.entity_access_service, &request_context).await?;
        service_context
            .service
            .set_member_role(&receipt, &member, self.role.into(), Approval::Direct)
            .await
            .map_err(team_admin_error)?;
        Ok(SetMemberRoleResponse {
            user_id: member.to_string(),
            role: self.role,
        })
    }
}

/// Parse a member's user id from a tool argument.
pub(super) fn parse_member_id(user_id: &str) -> Result<MacroUserIdStr<'static>, ToolCallError> {
    MacroUserIdStr::parse_from_str(user_id.trim())
        .map(|id| id.into_owned())
        .map_err(|err| ToolCallError {
            description: "invalid user id; use one from ListTeamMembers".to_string(),
            internal_error: anyhow::anyhow!("invalid user id: {err:?}"),
        })
}
