//! InviteOutsideTeamMember tool.

use super::{
    TeamAdminToolContext, access_review::GatedTeamChange, admin_receipt,
    invite_team_member::InviteTeamMemberResponse, invite_team_member::invite_summary,
    team_admin_error,
};
use crate::domain::team_admin::{AccessChange, Approval, TeamAdminService};
use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolCallError,
    ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::Deserialize;

/// Invite someone outside the team's own email domain, once a person
/// approves.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "InviteOutsideTeamMember",
    description = "Invite someone whose email is outside the team's own domain to the user's team. A person must approve it: they are asked to review it, or given a link to apply it in team settings. Team owners and admins only. A person already on another team cannot be invited."
)]
pub struct InviteOutsideTeamMember {
    /// The address to invite.
    #[schemars(description = "Email address to invite, e.g. \"jane@partner.com\".")]
    pub email: String,
}

impl ToolAnnotated for InviteOutsideTeamMember {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::additive("Invite outside team member").with_idempotent();
}

impl GatedTeamChange for InviteOutsideTeamMember {
    fn access_change(&self) -> Result<AccessChange, ToolCallError> {
        Ok(AccessChange::InviteOutsideDomain {
            email: self.email.clone(),
        })
    }
}

#[async_trait]
impl<ASvc, ESvc> AsyncTool<TeamAdminToolContext<ASvc, ESvc>> for InviteOutsideTeamMember
where
    ASvc: TeamAdminService,
    ESvc: EntityAccessService,
{
    type Output = InviteTeamMemberResponse;

    #[tracing::instrument(skip_all, fields(user_id=?request_context.user_id), err)]
    async fn call(
        &self,
        service_context: ServiceContext<TeamAdminToolContext<ASvc, ESvc>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt =
            admin_receipt(&*service_context.entity_access_service, &request_context).await?;
        let outcome = service_context
            .service
            .invite_member(&receipt, &self.email, Approval::ApprovedByPerson)
            .await
            .map_err(team_admin_error)?;
        Ok(invite_summary(outcome))
    }
}
