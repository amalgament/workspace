//! SetCrmDefaultStages tool: the team's default deal stages, as the CRM's
//! stage settings set them (`PUT /crm/stages`).

use std::sync::Arc;

use ai_toolset::{
    AsyncTool, AsyncToolCollection, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations,
    ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::stages::labels::CrmStageLabelService;

use super::{caller_team_receipt, crm_error};

/// Service context for the CRM stage tool.
pub struct CrmStageToolContext<St, ESvc>
where
    St: CrmStageLabelService,
    ESvc: EntityAccessService,
{
    /// Replaces the team's stages by name, over the stage service the stage
    /// settings use.
    pub stages: Arc<St>,
    /// Resolves the caller's team and role.
    pub entity_access_service: Arc<ESvc>,
}

impl<St, ESvc> Clone for CrmStageToolContext<St, ESvc>
where
    St: CrmStageLabelService,
    ESvc: EntityAccessService,
{
    fn clone(&self) -> Self {
        Self {
            stages: self.stages.clone(),
            entity_access_service: self.entity_access_service.clone(),
        }
    }
}

/// Create the CRM stage toolset.
pub fn crm_stage_toolset<St, ESvc>() -> AsyncToolCollection<CrmStageToolContext<St, ESvc>>
where
    St: CrmStageLabelService,
    ESvc: EntityAccessService,
{
    AsyncToolCollection::new().add_tool::<SetCrmDefaultStages, CrmStageToolContext<St, ESvc>>()
}

/// One stage of the team's default set.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolCrmStage {
    /// The stage id.
    pub id: Uuid,
    /// The stage label.
    pub label: String,
}

/// Response from [`SetCrmDefaultStages`].
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetCrmDefaultStagesResponse {
    /// The team's default stages, first to last.
    pub stages: Vec<ToolCrmStage>,
}

/// Set the team's default deal stages.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "SetCrmDefaultStages",
    description = "Set the team's default deal stages, first to last. New pipelines start with these. A stage whose name matches a current stage is kept, so records at it stay there. A current stage left out is removed only when no record sits on it; otherwise nothing changes and the error names those stages, so ask the user to move the records or keep the stage. Needs the team role the CRM settings require for editing stages."
)]
pub struct SetCrmDefaultStages {
    /// The stages in order.
    #[schemars(
        description = "Stage names first to last, e.g. [\"Lead\", \"Qualified\", \"Proposal\", \"Won\", \"Lost\"]."
    )]
    pub stages: Vec<String>,
}

impl ToolAnnotated for SetCrmDefaultStages {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::destructive("Set CRM default stages").with_idempotent();
}

#[async_trait]
impl<St, ESvc> AsyncTool<CrmStageToolContext<St, ESvc>> for SetCrmDefaultStages
where
    St: CrmStageLabelService,
    ESvc: EntityAccessService,
{
    type Output = SetCrmDefaultStagesResponse;

    #[tracing::instrument(skip_all, fields(user_id=?request_context.user_id), err)]
    async fn call(
        &self,
        service_context: ServiceContext<CrmStageToolContext<St, ESvc>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        let (team, _) =
            caller_team_receipt(&*service_context.entity_access_service, &request_context).await?;
        let set = service_context
            .stages
            .replace_stage_labels(&team, self.stages.clone())
            .await
            .map_err(crm_error)?;
        Ok(SetCrmDefaultStagesResponse {
            stages: set
                .stages
                .into_iter()
                .map(|stage| ToolCrmStage {
                    id: stage.id,
                    label: stage.label,
                })
                .collect(),
        })
    }
}
