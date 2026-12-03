use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::models::ViewAccessLevel;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::Deserialize;
use uuid::Uuid;

use super::{AppsToolContext, tool_error};
use crate::domain::models::AppActions;
use crate::domain::ports::AppService;

/// List what can be done with an app: what its buttons do.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ListAppActions",
    description = "List what an app can do, so you can use it the way the person does: its \
        declared actions (what its buttons and forms run, such as addLoan, with each input's \
        column, type and options), its named queries (reads, such as a total) and, for an app \
        that writes tables, the built-in addRow and updateRow, which are how an app without \
        declared actions writes. Call it when asked to use, press, click or work through an \
        app, then run what fits with RunAppAction. `consented` false means the person must open \
        the app and allow it first; nothing runs until they do. Ask once for any \
        required input the person did not give before running a write; never fill one with a \
        placeholder."
)]
pub struct ListAppActions {
    /// The app's id, from ListApps or a mention.
    pub app_id: Uuid,
}

impl ToolAnnotated for ListAppActions {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("List app actions");
}

#[async_trait]
impl<Service, EntityAccess> AsyncTool<AppsToolContext<Service, EntityAccess>> for ListAppActions
where
    Service: AppService,
    EntityAccess: EntityAccessService,
{
    type Output = AppActions;

    #[tracing::instrument(skip_all, fields(app_id = %self.app_id), err)]
    async fn call(
        &self,
        context: ServiceContext<AppsToolContext<Service, EntityAccess>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt = context
            .receipt::<ViewAccessLevel>(&request.user_id, self.app_id, "use")
            .await?;
        context.service.actions(receipt).await.map_err(tool_error)
    }
}
