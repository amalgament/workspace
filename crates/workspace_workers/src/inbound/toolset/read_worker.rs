use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::models::ViewAccessLevel;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::Deserialize;
use uuid::Uuid;

use super::{RunOrigin, ToolWorker, WorkersToolContext, tool_error};
use crate::domain::ports::WorkerService;

/// Read a worker's current code and manifest.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ReadWorker",
    description = "Read a worker's current version: its name, version number, code, manifest, \
        whether the user may run it now, and, when it is built from a code project, that \
        project's id and name. Call it before EditWorker and pass the version it \
        returns as baseVersion. Pass version to read an earlier version's code, such as the one a \
        run used; its result says it is not the current one."
)]
pub struct ReadWorker {
    /// The worker's id.
    pub worker_id: Uuid,
    /// An earlier version to read instead of the current one, such as the
    /// one a run used.
    #[serde(default)]
    pub version: Option<i32>,
}

impl ToolAnnotated for ReadWorker {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Read worker");
}

#[async_trait]
impl<Service, EntityAccess, Origin> AsyncTool<WorkersToolContext<Service, EntityAccess, Origin>>
    for ReadWorker
where
    Service: WorkerService,
    EntityAccess: EntityAccessService,
    Origin: RunOrigin,
{
    type Output = ToolWorker;

    #[tracing::instrument(skip_all, fields(user_id = ?request.user_id, worker_id = %self.worker_id), err)]
    async fn call(
        &self,
        context: ServiceContext<WorkersToolContext<Service, EntityAccess, Origin>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt = context
            .receipt::<ViewAccessLevel>(&request.user_id, self.worker_id, "read")
            .await?;
        let current = context.service.get(receipt).await.map_err(tool_error)?;
        let project_name = match current.project_id {
            Some(project_id) => context.projects.name(project_id, &request.user_id).await,
            None => None,
        };
        let Some(version) = self.version.filter(|version| *version != current.version) else {
            return Ok(ToolWorker::from(current).in_project(project_name));
        };
        let receipt = context
            .receipt::<ViewAccessLevel>(&request.user_id, self.worker_id, "read")
            .await?;
        let past = context
            .service
            .version(receipt, version)
            .await
            .map_err(tool_error)?;
        Ok(ToolWorker::past(current, past).in_project(project_name))
    }
}
