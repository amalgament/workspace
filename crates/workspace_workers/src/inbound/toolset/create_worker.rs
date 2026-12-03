use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::Deserialize;

use super::{CODE_REFERENCE, RunOrigin, ToolManifest, ToolWorker, WorkersToolContext, tool_error};
use crate::domain::models::{CreateWorker as CreateRequest, WorkerSharing};
use crate::domain::ports::WorkerService;

/// Create a worker from a description.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "CreateWorker",
    description = format!("Create new server code in the person's workspace that runs on its own \
        (no screen), such as \"every new lead gets a follow-up task\" or \"total this month's \
        loans\". Before writing it, read the data it works on: ListDatabases and \
        DescribeDatabase for tables, columns, column ids and option ids. Each call creates a new \
        one; after a timeout, read it with ReadWorker instead of creating it again. Returns it \
        with its id and version; try it with RunWorker. {CODE_REFERENCE}")
)]
pub struct CreateWorker {
    /// A short name, such as "Lead follow-up".
    pub name: String,
    /// The ES module exporting `async function main({ input, worker })`.
    pub source: String,
    /// Exactly what the code reads and writes.
    pub manifest: ToolManifest,
    /// Who besides the creator can open and run it: "private" (default) or "team".
    #[serde(default)]
    pub sharing: Option<ToolSharing>,
}

/// Who besides the creator can open and run a worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolSharing {
    /// Only the creator.
    Private,
    /// Everyone on the creator's team, each as themselves.
    Team,
}

impl From<ToolSharing> for WorkerSharing {
    fn from(sharing: ToolSharing) -> Self {
        match sharing {
            ToolSharing::Private => Self::Private,
            ToolSharing::Team => Self::Team,
        }
    }
}

impl ToolAnnotated for CreateWorker {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::additive("Create worker");
}

#[async_trait]
impl<Service, EntityAccess, Origin> AsyncTool<WorkersToolContext<Service, EntityAccess, Origin>>
    for CreateWorker
where
    Service: WorkerService,
    EntityAccess: EntityAccessService,
    Origin: RunOrigin,
{
    type Output = ToolWorker;

    #[tracing::instrument(skip_all, fields(user_id = ?request.user_id), err)]
    async fn call(
        &self,
        context: ServiceContext<WorkersToolContext<Service, EntityAccess, Origin>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        context
            .service
            .create(
                request.user_id,
                CreateRequest {
                    name: self.name.clone(),
                    source: self.source.clone(),
                    manifest: self.manifest.clone().into(),
                    sharing: self.sharing.map(Into::into),
                    note: Some("Created by AI".to_owned()),
                },
            )
            .await
            .map(ToolWorker::from)
            .map_err(tool_error)
    }
}
