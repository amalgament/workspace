use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolCallError,
    ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::models::ViewAccessLevel;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::Deserialize;
use uuid::Uuid;

use super::test_app::NO_TEST_RUNS;
use super::{AppsToolContext, tool_error};
use crate::domain::app_test::RemovedTestRows;
use crate::domain::ports::AppService;

/// Delete the rows a TestApp run added.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "RemoveAppTestRows",
    description = "Delete the rows one TestApp run added, and only those: the run's `testRows`, \
        recorded when it ran (for a day). Call it when the person agrees to remove the test \
        data; it is a delete, so the person approves it first. Rows the person changed since \
        are deleted too, so say which rows go."
)]
pub struct RemoveAppTestRows {
    /// The app's id.
    pub app_id: Uuid,
    /// The `runId` TestApp returned.
    pub run_id: Uuid,
}

impl ToolAnnotated for RemoveAppTestRows {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::destructive("Remove app test rows");
}

#[async_trait]
impl<Service, EntityAccess> AsyncTool<AppsToolContext<Service, EntityAccess>> for RemoveAppTestRows
where
    Service: AppService,
    EntityAccess: EntityAccessService,
{
    type Output = RemovedTestRows;

    #[tracing::instrument(skip_all, fields(app_id = %self.app_id, run_id = %self.run_id), err)]
    async fn call(
        &self,
        context: ServiceContext<AppsToolContext<Service, EntityAccess>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let Some(testing) = context.testing.clone() else {
            return Err(ToolCallError {
                description: NO_TEST_RUNS.to_owned(),
                internal_error: anyhow::anyhow!("no app test runner in this host"),
            });
        };
        let receipt = context
            .receipt::<ViewAccessLevel>(&request.user_id, self.app_id, "use")
            .await?;
        testing
            .remove_rows(receipt, self.run_id)
            .await
            .map_err(tool_error)
    }
}
