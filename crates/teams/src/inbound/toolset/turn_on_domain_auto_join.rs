//! TurnOnDomainAutoJoin tool.

use super::{
    TeamAdminToolContext, access_review::GatedTeamChange, admin_receipt, team_admin_error,
    update_team_settings::UpdateTeamSettingsResponse,
};
use crate::domain::team_admin::{AccessChange, Approval, TeamAdminService, TeamSettingsUpdate};
use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolCallError,
    ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::Deserialize;

/// Turn on domain auto-join, once a person approves.
#[derive(Debug, Clone, Deserialize, JsonSchema, Default)]
#[schemars(
    title = "TurnOnDomainAutoJoin",
    description = "Turn on domain auto-join for the user's team: people who sign up with the owner's email domain join the team. A person must approve it: they are asked to review it, or given a link to apply it in team settings. Team owners and admins only."
)]
pub struct TurnOnDomainAutoJoin {}

impl ToolAnnotated for TurnOnDomainAutoJoin {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::destructive("Turn on domain auto-join").with_idempotent();
}

impl GatedTeamChange for TurnOnDomainAutoJoin {
    fn access_change(&self) -> Result<AccessChange, ToolCallError> {
        Ok(AccessChange::TurnOnAutoJoin)
    }
}

#[async_trait]
impl<ASvc, ESvc> AsyncTool<TeamAdminToolContext<ASvc, ESvc>> for TurnOnDomainAutoJoin
where
    ASvc: TeamAdminService,
    ESvc: EntityAccessService,
{
    type Output = UpdateTeamSettingsResponse;

    #[tracing::instrument(skip_all, fields(user_id=?request_context.user_id), err)]
    async fn call(
        &self,
        service_context: ServiceContext<TeamAdminToolContext<ASvc, ESvc>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt =
            admin_receipt(&*service_context.entity_access_service, &request_context).await?;
        let settings = service_context
            .service
            .update_settings(
                &receipt,
                TeamSettingsUpdate {
                    name: None,
                    auto_join_domain: Some(true),
                },
                Approval::ApprovedByPerson,
            )
            .await
            .map_err(team_admin_error)?;
        Ok(UpdateTeamSettingsResponse {
            name: settings.name,
            auto_join_domain: settings.auto_join_domain,
            // This tool changes only domain auto-join.
            members_may_create_custom_connections: None,
        })
    }
}
