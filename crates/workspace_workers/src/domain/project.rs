//! Workers built from code projects: every change to a project's main files
//! arrives here already built into one module, and becomes the next version
//! of the project's worker.
//!
//! Nothing about consent or approval changes. A version built here is an
//! ordinary version row: its author runs it as themselves, anyone else
//! allows its manifest first, and schedules and events run it only after a
//! person approves that exact version, which now also names the commit and
//! the build it came from.

#[cfg(test)]
mod test;

use chrono::Utc;
use entity_access::domain::models::EditAccessLevel;
use entity_access::domain::ports::{AccessibleWorkers, EntityAccessService};
use macro_user_id::user_id::MacroUserIdStr;
use model_entity::EntityType;
use uuid::Uuid;
use workspace_apps::domain::models::DeclaredDatabase;

use super::models::{
    DeclaredConnection, DeclaredOperation, DeclaredPipeline, MAX_NOTE_CHARS, ProjectVersion,
    ProjectWorkerVersion, Worker, WorkerError, WorkerManifest, WorkerVersion,
};
use super::ports::{ProjectWorkerService, WorkerData, WorkerRepo};
use super::service::{WorkerServiceImpl, check_name, check_note, check_source, internal, on_team};

/// The project file's manifest, read strictly: a field this code does not
/// know is refused rather than ignored, so a typo never drops a right
/// silently and nothing unknown rides along into a consent.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StrictManifest {
    #[serde(default)]
    reads: Vec<StrictDatabase>,
    #[serde(default)]
    writes: Vec<StrictDatabase>,
    #[serde(default)]
    custom_connections: Vec<Uuid>,
    #[serde(default)]
    custom_operations: Vec<StrictOperation>,
    #[serde(default)]
    connections: Vec<StrictConnection>,
    #[serde(default)]
    crm_contacts: bool,
    #[serde(default)]
    pipelines: Vec<StrictPipeline>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StrictPipeline {
    pipeline_id: Uuid,
    fields: Vec<String>,
    #[serde(default)]
    create: bool,
    /// Set by the server on save, whatever is sent.
    #[serde(default)]
    name: Option<String>,
    /// Set by the server on save, whatever is sent.
    #[serde(default)]
    #[expect(dead_code, reason = "accepted and replaced on save")]
    field_ids: Option<Vec<Uuid>>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StrictOperation {
    connection: Uuid,
    method: custom_connections::domain::models::FetchMethod,
    path: String,
    /// Filled in from the connection on save, whatever is sent.
    #[serde(default)]
    description: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StrictDatabase {
    database_id: Uuid,
    table_ids: Vec<Uuid>,
    /// Set by the server on save, whatever is sent.
    #[serde(default)]
    name: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StrictConnection {
    app: String,
    actions: Vec<String>,
}

impl From<StrictManifest> for WorkerManifest {
    fn from(manifest: StrictManifest) -> Self {
        let databases = |list: Vec<StrictDatabase>| {
            list.into_iter()
                .map(|declared| DeclaredDatabase {
                    database_id: declared.database_id,
                    table_ids: declared.table_ids,
                    name: declared.name.unwrap_or_default(),
                })
                .collect()
        };
        Self {
            reads: databases(manifest.reads),
            writes: databases(manifest.writes),
            custom_connections: manifest.custom_connections,
            custom_operations: manifest
                .custom_operations
                .into_iter()
                .map(|declared| DeclaredOperation {
                    connection: declared.connection,
                    method: declared.method,
                    path: declared.path,
                    description: declared.description.unwrap_or_default(),
                })
                .collect(),
            connections: manifest
                .connections
                .into_iter()
                .map(|declared| DeclaredConnection {
                    app: declared.app,
                    actions: declared.actions,
                })
                .collect(),
            crm_contacts: manifest.crm_contacts,
            pipelines: manifest
                .pipelines
                .into_iter()
                .map(|declared| DeclaredPipeline {
                    pipeline_id: declared.pipeline_id,
                    fields: declared.fields,
                    create: declared.create,
                    name: declared.name.unwrap_or_default(),
                    field_ids: Vec::new(),
                })
                .collect(),
        }
    }
}

/// Read a project file's manifest, refusing unknown fields.
pub(crate) fn strict_manifest(manifest: serde_json::Value) -> Result<WorkerManifest, WorkerError> {
    // serde would read a list as the fields in order; only an object is a
    // manifest.
    if !manifest.is_object() {
        return Err(WorkerError::Invalid(
            "the manifest in amalgament.json is not valid (it must be an object). It may hold reads, writes, connections, customConnections, customOperations, crmContacts and pipelines"
                .to_owned(),
        ));
    }
    serde_json::from_value::<StrictManifest>(manifest)
        .map(Into::into)
        .map_err(|error| {
            WorkerError::Invalid(format!(
                "the manifest in amalgament.json is not valid ({error}). It may hold reads, writes, connections, customConnections, customOperations, crmContacts and pipelines"
            ))
        })
}

/// Who a new version is recorded as saved by. Saving a version lets its
/// saver run it without the consent card, which is right for code they
/// wrote. A used draft is code others may have written, so when it changes
/// what the worker may reach, nobody is recorded: everyone, the owner and
/// the person who used the draft included, allows the new rights on the
/// card before it runs as them.
fn saved_by(
    merged: bool,
    manifest: &WorkerManifest,
    running: &WorkerManifest,
    author: &MacroUserIdStr<'_>,
) -> String {
    if merged && manifest.rights() != running.rights() {
        String::new()
    } else {
        author.as_ref().to_owned()
    }
}

fn refused(reason: &str) -> WorkerError {
    WorkerError::Invalid(reason.to_owned())
}

const NO_AUTHOR: &str = "nobody is recorded as having made this change, so it cannot run. \
    Save the project again to make it runnable";
const NOT_AN_EDITOR: &str = "only people who can edit this app can change what it runs. \
    Ask its owner to save the change, or to give you edit access";
const NOT_STARTED: &str = "this project has not been made runnable yet. \
    The person who created it needs to save it once";
const OTHER_TEAM: &str = "the person who made this change is not on this project's team";
const MOVED: &str = "another change was saved at the same moment. \
    Save the project again to make this one runnable";

impl<Repo, Access, Data> WorkerServiceImpl<Repo, Access, Data>
where
    Repo: WorkerRepo,
    Access: EntityAccessService + AccessibleWorkers,
    Data: WorkerData,
{
    /// Whether `user` holds edit access on the worker. An access check that
    /// fails for any reason counts as no.
    async fn may_edit(&self, worker_id: Uuid, user: &MacroUserIdStr<'static>) -> bool {
        self.access
            .generate_entity_access_receipt::<EditAccessLevel>(
                user,
                None,
                &worker_id.to_string(),
                EntityType::Worker,
            )
            .await
            .is_ok()
    }
}

impl<Repo, Access, Data> ProjectWorkerService for WorkerServiceImpl<Repo, Access, Data>
where
    Repo: WorkerRepo,
    Access: EntityAccessService + AccessibleWorkers,
    Data: WorkerData,
{
    #[tracing::instrument(name = "workers.materialize", skip_all, fields(project_id = %version.project_id, worker_id, version), err)]
    async fn materialize(
        &self,
        version: ProjectVersion,
    ) -> Result<ProjectWorkerVersion, WorkerError> {
        // A commit whose author was lost cannot be checked against anyone's
        // access, so it never becomes code that runs.
        let author = version
            .author
            .as_deref()
            .ok_or_else(|| refused(NO_AUTHOR))?;
        let author = MacroUserIdStr::try_from(author.to_owned()).map_err(|_| refused(NO_AUTHOR))?;
        let manifest = strict_manifest(version.manifest)?;
        check_source(&version.source)?;
        // A long change message is cut to what a version note holds.
        let note: String = version.note.trim().chars().take(MAX_NOTE_CHARS).collect();
        let note = check_note(Some(&note), "Saved")?;
        // The author's own team, never the project's word for it.
        if self.team_of(&author).await? != Some(version.team_id) {
            return Err(refused(OTHER_TEAM));
        }
        let existing = self
            .repo
            .worker_of_project(version.project_id)
            .await
            .map_err(internal)?;
        let span = tracing::Span::current();
        let Some(worker_id) = existing else {
            // Only the project's creator brings its worker into being, and
            // owns it, exactly as if they had created the worker directly.
            if author.as_ref() != version.project_creator {
                return Err(refused(NOT_STARTED));
            }
            let manifest = self
                .checked_manifest(&author, version.team_id, manifest)
                .await?;
            let now = Utc::now();
            let worker = Worker {
                id: Uuid::now_v7(),
                name: check_name(&version.project_name)?,
                user_id: author.clone(),
                team_id: Some(version.team_id),
                current_version: 1,
                created_at: now,
                updated_at: now,
            };
            let created_by = saved_by(
                version.merged,
                &manifest,
                &WorkerManifest::default(),
                &author,
            );
            let first = WorkerVersion {
                version: 1,
                source: version.source,
                manifest,
                note,
                created_by,
                created_at: now,
            };
            self.repo
                .create_for_project(&worker, &first, version.project_id, &version.origin)
                .await
                .map_err(internal)?;
            span.record("worker_id", tracing::field::display(worker.id));
            span.record("version", 1);
            return Ok(ProjectWorkerVersion {
                worker_id: worker.id,
                version: 1,
            });
        };
        span.record("worker_id", tracing::field::display(worker_id));
        let stored = self
            .repo
            .get(worker_id)
            .await
            .map_err(internal)?
            .ok_or(WorkerError::NotFound)?;
        if stored.worker.team_id != Some(version.team_id)
            || !on_team(&stored.worker, &author, Some(version.team_id))
        {
            return Err(refused(OTHER_TEAM));
        }
        // Any teammate can save a project's files; only someone who may edit
        // the worker changes the code that runs as other people.
        if !self.may_edit(worker_id, &author).await {
            return Err(refused(NOT_AN_EDITOR));
        }
        let current = stored.worker.current_version;
        let manifest = self
            .checked_manifest(&author, version.team_id, manifest)
            .await?;
        // The same code and the same rights are the same version: a retried
        // record, or a change to a file the app does not import, adds
        // nothing and so leaves an approval standing.
        let running = self.version_of(worker_id, current).await?;
        if running.source == version.source && running.manifest == manifest {
            return Ok(ProjectWorkerVersion {
                worker_id,
                version: current,
            });
        }
        let created_by = saved_by(version.merged, &manifest, &running.manifest, &author);
        let next = WorkerVersion {
            version: current + 1,
            source: version.source,
            manifest,
            note,
            created_by,
            created_at: Utc::now(),
        };
        if !self
            .repo
            .add_project_version(worker_id, &next, &version.origin)
            .await
            .map_err(internal)?
        {
            return Err(refused(MOVED));
        }
        span.record("version", next.version);
        Ok(ProjectWorkerVersion {
            worker_id,
            version: next.version,
        })
    }

    async fn may_change(
        &self,
        project_id: Uuid,
        project_creator: &str,
        user: &str,
    ) -> Result<bool, WorkerError> {
        let existing = self
            .repo
            .worker_of_project(project_id)
            .await
            .map_err(internal)?;
        let Some(worker_id) = existing else {
            return Ok(user == project_creator);
        };
        let Ok(user) = MacroUserIdStr::try_from(user.to_owned()) else {
            return Ok(false);
        };
        Ok(self.may_edit(worker_id, &user).await)
    }

    async fn project_worker(&self, project_id: Uuid) -> Result<Option<Uuid>, WorkerError> {
        self.repo
            .worker_of_project(project_id)
            .await
            .map_err(internal)
    }
}
