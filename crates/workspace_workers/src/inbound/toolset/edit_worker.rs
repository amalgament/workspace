use ai_toolset::ToolCallError;
use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::models::{EditAccessLevel, ViewAccessLevel};
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::Deserialize;
use uuid::Uuid;

use super::{
    CODE_REFERENCE, ProjectEdit, ProjectEditOutcome, RunOrigin, ToolManifest, ToolWorker,
    WorkersToolContext, tool_error,
};
use crate::domain::models::{UpdateWorker, WorkerError};
use crate::domain::ports::WorkerService;
use crate::domain::run::models::RunTrigger;

/// Change a worker, saved as a new version the person can roll back.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "EditWorker",
    description = format!("Change an existing worker, such as \"also skip leads without an \
        email\" or a fix for a failed run (ListWorkerRuns shows what went wrong). Call \
        ReadWorker first, change what was asked and keep everything else. The source is \
        replaced whole when given and kept when left out; the manifest likewise. When the change \
        reads or writes something new, send the full new manifest. The change is saved as a new \
        version the person can roll back, so never refuse a change for fear of losing the old \
        one. A new version needs a new approval before schedules and events run it. If the \
        worker changed since baseVersion, nothing is saved: ReadWorker again and redo the \
        change. When ReadWorker shows a projectId, the worker is built from a code project: a \
        source here replaces the project's entry file and a manifest replaces the one in \
        amalgament.json, saved to the project as one change; for anything across several files \
        use ReadFiles and WriteFiles on that project instead. {CODE_REFERENCE}")
)]
pub struct EditWorker {
    /// The worker's id.
    pub worker_id: Uuid,
    /// The version ReadWorker returned.
    pub base_version: i32,
    /// What this change does, in a few plain words, shown in the version history.
    pub note: String,
    /// A new name.
    #[serde(default)]
    pub name: Option<String>,
    /// The full new module.
    #[serde(default)]
    pub source: Option<String>,
    /// The full new manifest of what the code reads and writes.
    #[serde(default)]
    pub manifest: Option<ToolManifest>,
}

impl ToolAnnotated for EditWorker {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::destructive("Edit worker");
}

impl EditWorker {
    /// The service request this edit makes.
    pub(crate) fn update(&self) -> UpdateWorker {
        UpdateWorker {
            name: self.name.clone(),
            source: self.source.clone(),
            manifest: self.manifest.clone().map(Into::into),
            note: Some(self.note.clone()),
            sharing: None,
            base_version: Some(self.base_version),
        }
    }
}

#[async_trait]
impl<Service, EntityAccess, Origin> AsyncTool<WorkersToolContext<Service, EntityAccess, Origin>>
    for EditWorker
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
            .receipt::<EditAccessLevel>(&request.user_id, self.worker_id, "edit")
            .await?;
        if self.source.is_none() && self.manifest.is_none() {
            return context
                .service
                .update(receipt, self.update())
                .await
                .map(ToolWorker::from)
                .map_err(tool_error);
        }
        let view = context
            .receipt::<ViewAccessLevel>(&request.user_id, self.worker_id, "read")
            .await?;
        let current = context.service.get(view).await.map_err(tool_error)?;
        let Some(project_id) = current.project_id else {
            return context
                .service
                .update(receipt, self.update())
                .await
                .map(ToolWorker::from)
                .map_err(tool_error);
        };
        // A project-built worker's code is its project's files, so the edit
        // is saved there and comes back as the worker's next version.
        if self.base_version != current.version {
            return Err(tool_error(WorkerError::Stale {
                base: self.base_version,
                current: current.version,
            }));
        }
        let outcome = context
            .projects
            .edit(ProjectEdit {
                project_id,
                user: request.user_id.clone(),
                source: self.source.clone(),
                manifest: self.manifest.clone().map(Into::into),
                note: self.note.clone(),
                mcp: Origin::TRIGGER == RunTrigger::Mcp,
            })
            .await
            .map_err(|description| ToolCallError {
                internal_error: anyhow::anyhow!("project edit refused"),
                description,
            })?;
        if let ProjectEditOutcome::CannotRunYet(reason) = outcome {
            return Err(ToolCallError {
                description: format!(
                    "The change was saved to the project, but this version can't run yet: \
                     {reason}. The version before it still runs. Fix the project's files and \
                     save again."
                ),
                internal_error: anyhow::anyhow!("project version could not be built"),
            });
        }
        if let Some(name) = &self.name {
            context
                .service
                .update(
                    receipt,
                    UpdateWorker {
                        name: Some(name.clone()),
                        ..UpdateWorker::default()
                    },
                )
                .await
                .map_err(tool_error)?;
        }
        let view = context
            .receipt::<ViewAccessLevel>(&request.user_id, self.worker_id, "read")
            .await?;
        let name = context.projects.name(project_id, &request.user_id).await;
        context
            .service
            .get(view)
            .await
            .map(|worker| ToolWorker::from(worker).in_project(name))
            .map_err(tool_error)
    }
}
