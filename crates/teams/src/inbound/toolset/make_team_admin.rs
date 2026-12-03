//! MakeTeamAdmin tool.

use super::{
    TeamAdminToolContext,
    access_review::GatedTeamChange,
    admin_receipt,
    set_member_role::{SetMemberRoleResponse, ToolAssignableRole, parse_member_id},
    team_admin_error,
};
use crate::domain::team_admin::{AccessChange, Approval, AssignableTeamRole, TeamAdminService};
use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolCallError,
    ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::Deserialize;

/// Make a team member an admin, once a person approves.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "MakeTeamAdmin",
    description = "Make a member of the user's team an admin. A person must approve it: they are asked to review it, or given a link to apply it in team settings. Team owners and admins only. Get user ids from ListTeamMembers."
)]
pub struct MakeTeamAdmin {
    /// The member to promote.
    #[schemars(description = "The member's user id from ListTeamMembers.")]
    pub user_id: String,
}

impl ToolAnnotated for MakeTeamAdmin {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::destructive("Make team admin").with_idempotent();
}

impl GatedTeamChange for MakeTeamAdmin {
    fn access_change(&self) -> Result<AccessChange, ToolCallError> {
        Ok(AccessChange::MakeAdmin {
            user_id: parse_member_id(&self.user_id)?,
        })
    }
}

#[async_trait]
impl<ASvc, ESvc> AsyncTool<TeamAdminToolContext<ASvc, ESvc>> for MakeTeamAdmin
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
            .set_member_role(
                &receipt,
                &member,
                AssignableTeamRole::Admin,
                Approval::ApprovedByPerson,
            )
            .await
            .map_err(team_admin_error)?;
        Ok(SetMemberRoleResponse {
            user_id: member.to_string(),
            role: ToolAssignableRole::Admin,
        })
    }
}
