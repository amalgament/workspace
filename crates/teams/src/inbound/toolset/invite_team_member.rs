//! InviteTeamMember tool.

use super::{TeamAdminToolContext, admin_receipt, team_admin_error};
use crate::domain::team_admin::{Approval, InviteMemberOutcome, TeamAdminService};
use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Response from [`InviteTeamMember`].
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InviteTeamMemberResponse {
    /// What happened, in one line.
    pub summary: String,
}

/// Invite someone to the caller's team.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "InviteTeamMember",
    description = "Invite someone at the team's own email domain to the user's team. They get an invite email and join when they accept. Team owners and admins only. A person already on another team cannot be invited. For an address on any other domain use InviteOutsideTeamMember, which asks a person to approve."
)]
pub struct InviteTeamMember {
    /// The address to invite.
    #[schemars(description = "Email address to invite, e.g. \"jane@acme.com\".")]
    pub email: String,
}

impl ToolAnnotated for InviteTeamMember {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::additive("Invite team member").with_idempotent();
}

#[async_trait]
impl<ASvc, ESvc> AsyncTool<TeamAdminToolContext<ASvc, ESvc>> for InviteTeamMember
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
            .invite_member(&receipt, &self.email, Approval::Direct)
            .await
            .map_err(team_admin_error)?;
        Ok(invite_summary(outcome))
    }
}

/// What an invite did, in one line.
pub(super) fn invite_summary(outcome: InviteMemberOutcome) -> InviteTeamMemberResponse {
    let summary = match outcome {
        InviteMemberOutcome::Invited => "Sent the invite.",
        InviteMemberOutcome::AlreadyInvited => "They already have a pending invite.",
        InviteMemberOutcome::AlreadyMember => "They are already on the team.",
    };
    InviteTeamMemberResponse {
        summary: summary.to_string(),
    }
}
