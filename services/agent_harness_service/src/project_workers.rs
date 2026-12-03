//! Where code projects and workers meet. A code project of kind worker runs
//! as one worker: the projects service hands every built main version to
//! the workers service ([`ProjectWorkerRuntime`]), and the worker tools
//! change a project-built worker's code by saving its project's files
//! ([`ProjectsForWorkers`]). Neither crate knows the other; this host joins
//! them, and only when both `CODE_PROJECTS_ENABLED` and `WORKERS_ENABLED`
//! are on.

use std::sync::Arc;

use async_trait::async_trait;
use code_projects::domain::models::{CodeProject, CodeProjectError};
use code_projects::domain::ports::{WorkerBuild, WorkerRuntimePort};
use code_projects::domain::service::CodeProjectService;
use entity_access::domain::ports::EntityAccessService;
use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;
use workspace_workers::domain::models::{ProjectVersion, VersionOrigin, WorkerError};
use workspace_workers::domain::ports::ProjectWorkerService;
use workspace_workers::inbound::toolset::{
    NoWorkerProjects, ProjectEdit, ProjectEditOutcome, WorkerProjects,
};

/// What a failure nobody can act on is told.
const RETRY: &str =
    "this version could not be prepared to run just now. Save the project again to retry";

/// The workers service as the projects service's runtime.
pub struct ProjectWorkerRuntime<Workers> {
    workers: Arc<Workers>,
}

impl<Workers> ProjectWorkerRuntime<Workers> {
    /// A runtime over the host's workers service.
    pub fn new(workers: Arc<Workers>) -> Self {
        Self { workers }
    }
}

fn storage(error: WorkerError) -> CodeProjectError {
    CodeProjectError::Storage(error.to_string())
}

#[async_trait]
impl<Workers: ProjectWorkerService> WorkerRuntimePort for ProjectWorkerRuntime<Workers> {
    async fn materialize(&self, project: &CodeProject, build: WorkerBuild) -> Result<(), String> {
        self.workers
            .materialize(ProjectVersion {
                project_id: project.id,
                project_name: project.name.clone(),
                project_creator: project.created_by.clone(),
                team_id: project.team_id,
                author: Some(build.author),
                note: build.note,
                merged: build.merged,
                source: build.source,
                manifest: build.manifest,
                origin: VersionOrigin {
                    commit_sha: build.commit_sha,
                    bundle_sha256: build.bundle_sha256,
                },
            })
            .await
            .map(|_| ())
            .map_err(|error| match error {
                // Written for the person: a bad manifest, no edit access.
                WorkerError::Invalid(reason) => reason,
                WorkerError::NoTeam | WorkerError::OtherTeam => {
                    "the person who made this change is not on this project's team".to_owned()
                }
                other => {
                    tracing::error!(project_id = %project.id, error = ?other, "project version not materialized");
                    RETRY.to_owned()
                }
            })
    }

    async fn may_change(
        &self,
        project: &CodeProject,
        user: &str,
    ) -> Result<bool, CodeProjectError> {
        self.workers
            .may_change(project.id, &project.created_by, user)
            .await
            .map_err(storage)
    }

    async fn worker_of(&self, project_id: Uuid) -> Result<Option<Uuid>, CodeProjectError> {
        self.workers
            .project_worker(project_id)
            .await
            .map_err(storage)
    }
}

/// The projects service as the worker tools' way to change a project-built
/// worker's code.
pub struct ProjectsForWorkers<Access> {
    projects: Arc<CodeProjectService>,
    access: Arc<Access>,
}

impl<Access: EntityAccessService> ProjectsForWorkers<Access> {
    async fn team(&self, user: &MacroUserIdStr<'static>) -> Option<Uuid> {
        self.access
            .get_user_team(user)
            .await
            .ok()
            .flatten()
            .map(|team| team.team_id)
    }
}

/// The worker tools' projects port for this host: the real one when code
/// projects are on, and one that says they are off otherwise.
pub fn worker_projects<Access: EntityAccessService>(
    projects: Option<Arc<CodeProjectService>>,
    access: Arc<Access>,
) -> Arc<dyn WorkerProjects> {
    match projects {
        Some(projects) => Arc::new(ProjectsForWorkers { projects, access }),
        None => Arc::new(NoWorkerProjects),
    }
}

/// The text the model reads when a project edit was not saved.
fn edit_refusal(error: &CodeProjectError) -> String {
    match error {
        CodeProjectError::NotFound => {
            "The project this is built from could not be found.".to_owned()
        }
        CodeProjectError::Forbidden => "Only the project's creator, or people who can edit this \
            app, can change what it runs. Nothing was saved."
            .to_owned(),
        CodeProjectError::Conflict { .. } | CodeProjectError::MainMoved { .. } => "The project changed just now, so nothing was \
            saved. ReadWorker again and redo the change."
            .to_owned(),
        CodeProjectError::Limit(_)
        | CodeProjectError::Invalid(_)
        | CodeProjectError::DraftMerged => {
            format!("Nothing was saved: {error}.")
        }
        CodeProjectError::Storage(_)
        | CodeProjectError::Artifacts(_)
        | CodeProjectError::Git(_) => {
            "Project storage is unavailable, so nothing was saved. Try again shortly.".to_owned()
        }
    }
}

#[async_trait]
impl<Access: EntityAccessService> WorkerProjects for ProjectsForWorkers<Access> {
    async fn name(&self, project_id: Uuid, user: &MacroUserIdStr<'static>) -> Option<String> {
        let team = self.team(user).await?;
        self.projects
            .get(team, project_id)
            .await
            .ok()
            .map(|project| project.name)
    }

    #[tracing::instrument(name = "project_workers.edit", skip_all, fields(project_id = %edit.project_id), err)]
    async fn edit(&self, edit: ProjectEdit) -> Result<ProjectEditOutcome, String> {
        let team = self
            .team(&edit.user)
            .await
            .ok_or_else(|| edit_refusal(&CodeProjectError::NotFound))?;
        let manifest = edit
            .manifest
            .map(serde_json::to_value)
            .transpose()
            .map_err(|_| "The manifest could not be read. Nothing was saved.".to_owned())?;
        self.projects
            .write_worker_entry(
                team,
                edit.project_id,
                edit.user.as_ref(),
                edit.source.as_deref(),
                manifest,
                &edit.note,
                if edit.mcp { "mcp" } else { "chat" },
            )
            .await
            .map_err(|error| edit_refusal(&error))?;
        let state = self
            .projects
            .run_state(team, edit.project_id)
            .await
            .map_err(|error| edit_refusal(&error))?;
        Ok(match state.cant_run_reason {
            Some(reason) => ProjectEditOutcome::CannotRunYet(reason),
            None => ProjectEditOutcome::Runs,
        })
    }
}

#[cfg(test)]
mod test;
