use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::models::EditAccessLevel;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::Deserialize;
use uuid::Uuid;

use super::{AppsToolContext, ToolApp, saved, tool_error};
use crate::domain::ports::AppService;

/// Bring back an earlier version of an app, saved as a new one.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "RestoreApp",
    description = "Bring back an earlier version of an app, such as the `restorePoint` EditApp \
        returned when a change broke it (TestApp failed), or a version the person asks for. The earlier code, \
        queries and manifest are saved as a new version, so nothing is lost and the restore \
        can itself be undone. If the app changed since baseVersion, nothing is restored: \
        ReadApp again and decide. Tell the person which version is back and why."
)]
pub struct RestoreApp {
    /// The app's id.
    pub app_id: Uuid,
    /// The version to bring back.
    pub version: i32,
    /// The version ReadApp, EditApp or TestApp last returned as current.
    pub base_version: i32,
}

impl ToolAnnotated for RestoreApp {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::destructive("Restore app version");
}

#[async_trait]
impl<Service, EntityAccess> AsyncTool<AppsToolContext<Service, EntityAccess>> for RestoreApp
where
    Service: AppService,
    EntityAccess: EntityAccessService,
{
    type Output = ToolApp;

    #[tracing::instrument(skip_all, fields(app_id = %self.app_id, version = self.version), err)]
    async fn call(
        &self,
        context: ServiceContext<AppsToolContext<Service, EntityAccess>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt = context
            .receipt::<EditAccessLevel>(&request.user_id, self.app_id, "edit")
            .await?;
        let app = context
            .service
            .restore(receipt, self.version, Some(self.base_version))
            .await
            .map_err(tool_error)?;
        Ok(saved(context.service.as_ref(), &request.user_id, app, &[]).await)
    }
}
