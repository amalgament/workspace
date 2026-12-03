use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::models::ViewAccessLevel;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::Deserialize;
use uuid::Uuid;

use super::{AppsToolContext, ToolApp, tool_error};
use crate::domain::ports::AppService;

/// Read an app's current code and queries.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ReadApp",
    description = "Read an app's current version: its name, version number, HTML, CSS, JS, \
        named queries and manifest. Call it before EditApp and pass the version it returns as baseVersion."
)]
pub struct ReadApp {
    /// The app's id.
    pub app_id: Uuid,
}

impl ToolAnnotated for ReadApp {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Read app");
}

#[async_trait]
impl<Service, EntityAccess> AsyncTool<AppsToolContext<Service, EntityAccess>> for ReadApp
where
    Service: AppService,
    EntityAccess: EntityAccessService,
{
    type Output = ToolApp;

    #[tracing::instrument(skip_all, fields(user_id = ?request.user_id, app_id = %self.app_id), err)]
    async fn call(
        &self,
        context: ServiceContext<AppsToolContext<Service, EntityAccess>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt = context
            .receipt::<ViewAccessLevel>(&request.user_id, self.app_id, "read")
            .await?;
        context
            .service
            .get(receipt)
            .await
            .map(ToolApp::from)
            .map_err(tool_error)
    }
}
