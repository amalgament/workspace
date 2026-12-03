//! RemoveMember tool.

use super::{
    TeamAdminToolContext, access_review::GatedTeamChange, admin_receipt,
    set_member_role::parse_member_id, team_admin_error,
};
use crate::domain::team_admin::{AccessChange, Approval, TeamAdminService};
use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolCallError,
    ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Response from [`RemoveMember`].
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RemoveMemberResponse {
    /// The member removed.
    pub user_id: String,
    /// What happened, in one line.
    pub summary: String,
}

/// Remove a member from the caller's team.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "RemoveMember",
    description = "Remove a member from the user's team. They lose access to the team's shared work. A person must approve it: they are asked to review it, or given a link to apply it in team settings. Team owners and admins only. The owner cannot be removed. Get user ids from ListTeamMembers."
)]
pub struct RemoveMember {
    /// The member to remove.
    #[schemars(description = "The member's user id from ListTeamMembers.")]
    pub user_id: String,
}

impl ToolAnnotated for RemoveMember {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::destructive("Remove team member");
}

impl GatedTeamChange for RemoveMember {
    fn access_change(&self) -> Result<AccessChange, ToolCallError> {
        Ok(AccessChange::RemoveMember {
            user_id: parse_member_id(&self.user_id)?,
        })
    }
}

#[async_trait]
impl<ASvc, ESvc> AsyncTool<TeamAdminToolContext<ASvc, ESvc>> for RemoveMember
where
    ASvc: TeamAdminService,
    ESvc: EntityAccessService,
{
    type Output = RemoveMemberResponse;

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
            .remove_member(&receipt, &member, Approval::ApprovedByPerson)
            .await
            .map_err(team_admin_error)?;
        Ok(RemoveMemberResponse {
            user_id: member.to_string(),
            summary: "Removed them from the team.".to_string(),
        })
    }
}
