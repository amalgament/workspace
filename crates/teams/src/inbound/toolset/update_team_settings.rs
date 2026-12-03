//! UpdateTeamSettings tool.

use super::{TeamAdminToolContext, admin_receipt, team_admin_error};
use crate::domain::team_admin::{Approval, TeamAdminService, TeamSettingsUpdate};
use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Response from [`UpdateTeamSettings`].
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateTeamSettingsResponse {
    /// The team name.
    pub name: String,
    /// The email domain new sign-ups join the team from, or null when
    /// domain auto-join is off.
    pub auto_join_domain: Option<String>,
    /// Whether members may make custom connections, when this call changed
    /// it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub members_may_create_custom_connections: Option<bool>,
}

/// Change the team name or domain auto-join.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "UpdateTeamSettings",
    description = "Rename the user's team, turn domain auto-join off, or stop members (everyone who is not an owner or admin) from making custom connections. Turning auto-join on needs a person's approval, so use TurnOnDomainAutoJoin for that; letting members make custom connections again is done by an owner or admin in Settings. Team owners and admins only. Leave a field out to keep it."
)]
pub struct UpdateTeamSettings {
    /// The new team name.
    #[schemars(description = "New team name. Omit to keep it.")]
    pub name: Option<String>,
    /// Turn domain auto-join on or off.
    #[schemars(
        description = "false to turn domain auto-join off. true needs a person's approval and is refused here. Omit to keep it."
    )]
    pub auto_join_domain: Option<bool>,
    /// Stop members making custom connections.
    #[schemars(
        description = "false to stop members who are not owners or admins from making custom connections (owners and admins still can, and connections already made stay). true is refused here: an owner or admin turns it back on in Settings. Omit to keep it."
    )]
    #[serde(default)]
    pub members_may_create_custom_connections: Option<bool>,
}

/// Told when the AI is asked to let members make custom connections again.
const MEMBERS_ON_IN_SETTINGS: &str = "Letting members make custom connections again is done by a team owner or admin in Settings, not here. Nothing was changed.";

impl ToolAnnotated for UpdateTeamSettings {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::destructive("Update team settings").with_idempotent();
}

#[async_trait]
impl<ASvc, ESvc> AsyncTool<TeamAdminToolContext<ASvc, ESvc>> for UpdateTeamSettings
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
        // Widening who may make connections is a person's own click; check
        // before any write so a refused call changes nothing.
        if self.members_may_create_custom_connections == Some(true) {
            return Err(ai_toolset::ToolCallError {
                internal_error: anyhow::anyhow!("members_may_create true refused in the tool"),
                description: MEMBERS_ON_IN_SETTINGS.to_owned(),
            });
        }
        let receipt =
            admin_receipt(&*service_context.entity_access_service, &request_context).await?;
        // Stopping members is applied first: it only narrows, so a later
        // refusal of another field leaves nothing wider than asked.
        let members_may_create_custom_connections = match (
            self.members_may_create_custom_connections,
            &service_context.custom_connections,
        ) {
            (None, _) => None,
            (Some(_), None) => {
                return Err(ai_toolset::ToolCallError {
                    internal_error: anyhow::anyhow!("no custom connection policy wired"),
                    description: "Custom connections cannot be changed here. Nothing was changed."
                        .to_owned(),
                });
            }
            (Some(allowed), Some(policy)) => Some(
                policy
                    .set_members_may_create(&request_context.user_id, allowed)
                    .await
                    .map_err(|text| ai_toolset::ToolCallError {
                        internal_error: anyhow::anyhow!("custom connection policy refused"),
                        description: text,
                    })?,
            ),
        };
        let settings = service_context
            .service
            .update_settings(
                &receipt,
                TeamSettingsUpdate {
                    name: self.name.clone(),
                    auto_join_domain: self.auto_join_domain,
                },
                Approval::Direct,
            )
            .await
            .map_err(team_admin_error)?;
        Ok(UpdateTeamSettingsResponse {
            name: settings.name,
            auto_join_domain: settings.auto_join_domain,
            members_may_create_custom_connections,
        })
    }
}
