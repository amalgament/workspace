//! Team-scoped project operations and write policy.

use super::bundle::{self, PROJECT_FILE, SourceContent, SourceFiles};
use super::models::ProjectRunState;
use super::models::{
    CodeCommit, CodeDraft, CodeProject, CodeProjectError as Error, FileChange, MAX_COMMIT_BYTES,
    MAX_FILE_BYTES, MAX_REPO_BYTES, MAX_TEAM_PROJECTS, ProjectKind,
};
use super::ports::{
    ArtifactsRepoPort, CodeProjectRepo, GitWriterPort, PushedCommit, RepoToken, SecretScanPort,
    WorkerBuild, WorkerRuntimePort,
};
use tracing::Instrument;

#[cfg(test)]
pub(crate) mod test;
use chrono::Utc;
use std::sync::Arc;
use uuid::Uuid;

/// How a commit adopted after its audit row was lost is recorded.
const VIA_RECOVERED: &str = "recovered";
/// The only branch that is not a draft.
const MAIN: &str = "main";
/// Why an adopted commit never runs: nobody can vouch for it.
const NO_AUTHOR: &str = "nobody is recorded as having made this change, so it cannot run. \
    Save the project again to make it runnable";
/// What a failed read of the project's files is told.
const UNREADABLE: &str = "the project's files could not be read just now. \
    Save the project again to retry";

/// The source files a build of a just-pushed main commit reads, or why they
/// could not be read. `None` when the push is not one that runs.
type BuildFiles = Option<Result<SourceFiles, Error>>;

/// Run a push and the record of it to completion even when the caller stops
/// waiting (a dropped request), so the two cannot be split by cancellation.
async fn detached<T: Send + 'static>(
    work: impl Future<Output = Result<T, Error>> + Send + 'static,
) -> Result<T, Error> {
    tokio::spawn(work.in_current_span())
        .await
        .map_err(|_| Error::Storage("write task ended early".into()))?
}

/// Coordinates metadata, Artifacts REST and Git writes.
#[derive(Clone)]
pub struct CodeProjectService {
    repo: Arc<dyn CodeProjectRepo>,
    artifacts: Arc<dyn ArtifactsRepoPort>,
    git: Arc<dyn GitWriterPort>,
    scanner: Arc<dyn SecretScanPort>,
    namespace: String,
    /// What runs worker projects; `None` leaves them as storage only.
    runtime: Option<Arc<dyn WorkerRuntimePort>>,
}

impl CodeProjectService {
    /// Construct a service for one configured Artifacts namespace.
    pub fn new(
        repo: Arc<dyn CodeProjectRepo>,
        artifacts: Arc<dyn ArtifactsRepoPort>,
        git: Arc<dyn GitWriterPort>,
        scanner: Arc<dyn SecretScanPort>,
        namespace: String,
    ) -> Self {
        Self {
            repo,
            artifacts,
            git,
            scanner,
            namespace,
            runtime: None,
        }
    }

    /// The same service, running projects of kind worker through `runtime`:
    /// every change to such a project's main files is built and handed to
    /// it. Without one, a worker project is files and history only.
    #[must_use]
    pub fn with_worker_runtime(mut self, runtime: Arc<dyn WorkerRuntimePort>) -> Self {
        self.runtime = Some(runtime);
        self
    }

    /// The runtime, when `project` is one it runs.
    fn runtime_for(&self, project: &CodeProject) -> Option<&Arc<dyn WorkerRuntimePort>> {
        self.runtime
            .as_ref()
            .filter(|_| project.kind == ProjectKind::Worker)
    }

    /// Refuse a change to what a worker project runs from anyone but its
    /// creator (until its worker exists) or the people who may edit that
    /// worker. Any teammate may still read it and write to a draft.
    async fn check_may_change(&self, project: &CodeProject, by: &str) -> Result<(), Error> {
        if let Some(runtime) = self.runtime_for(project)
            && !runtime.may_change(project, by).await?
        {
            return Err(Error::Forbidden);
        }
        Ok(())
    }

    /// Build the files of main commit `sha` and hand the result to the
    /// runtime. A failure never undoes the commit: the reason is recorded
    /// on the project and the version before it keeps running.
    #[tracing::instrument(name = "code_projects.materialize", skip_all, fields(team_id = %team, project_id = %project.id, runs))]
    async fn materialize(
        &self,
        team: Uuid,
        project: &CodeProject,
        sha: &str,
        author: Option<&str>,
        note: &str,
        files: BuildFiles,
        merged: bool,
    ) {
        let Some(runtime) = self.runtime_for(project) else {
            return;
        };
        // One build of a project at a time, across hosts, and only of its
        // newest version: a change that was overtaken while it waited is
        // left to the newer one, so an older version never lands on top.
        let _building = match self.repo.lock_builds(project.id).await {
            Ok(guard) => guard,
            Err(error) => {
                tracing::error!(project_id = %project.id, %error, "worker project build lock failed");
                let _ = self
                    .repo
                    .set_run_blocked(team, project.id, Some(UNREADABLE))
                    .await;
                return;
            }
        };
        match self.repo.branch_head(team, project.id, MAIN).await {
            Ok(head) if head.as_deref() == Some(sha) => {}
            _ => return,
        }
        let outcome: Result<(), String> = async {
            let author = author.ok_or(NO_AUTHOR)?;
            let files = files
                .unwrap_or_else(|| Err(Error::Git("files not read".into())))
                .map_err(|error| {
                    tracing::warn!(project_id = %project.id, %error, "worker project files unreadable");
                    UNREADABLE
                })?;
            // Off the async workers: a build is CPU work on input a person
            // wrote, and must never be able to stall or take down a worker
            // thread that serves everyone.
            let built = tokio::task::spawn_blocking(move || bundle::build(&files))
                .await
                .map_err(|error| {
                    tracing::error!(project_id = %project.id, %error, "worker project build did not finish");
                    UNREADABLE
                })?
                .map_err(|error| error.0)?;
            runtime
                .materialize(
                    project,
                    WorkerBuild {
                        commit_sha: sha.to_owned(),
                        author: author.to_owned(),
                        note: note.to_owned(),
                        merged,
                        source: built.source,
                        bundle_sha256: built.sha256,
                        manifest: built.manifest,
                    },
                )
                .await
        }
        .await;
        tracing::Span::current().record("runs", outcome.is_ok());
        if let Err(error) = self
            .repo
            .set_run_blocked(team, project.id, outcome.as_ref().err().map(String::as_str))
            .await
        {
            tracing::error!(project_id = %project.id, %error, "worker project run state not recorded");
        }
    }

    /// Whether and how a project runs, for the tools and the project page.
    #[tracing::instrument(name = "code_projects.run_state", skip_all, fields(team_id = %team, project_id = %id), err)]
    pub async fn run_state(&self, team: Uuid, id: Uuid) -> Result<ProjectRunState, Error> {
        let project = self.project(team, id).await?;
        let Some(runtime) = self.runtime_for(&project) else {
            return Ok(ProjectRunState::default());
        };
        Ok(ProjectRunState {
            worker_id: runtime.worker_of(id).await?,
            cant_run_reason: self.repo.run_blocked(team, id).await?,
        })
    }

    /// Replace a worker project's entry file, its manifest, or both, as one
    /// change to main: what editing a project-built worker means.
    #[tracing::instrument(name = "code_projects.write_worker_entry", skip_all, fields(team_id = %team, project_id = %id), err)]
    pub async fn write_worker_entry(
        &self,
        team: Uuid,
        id: Uuid,
        by: &str,
        source: Option<&str>,
        manifest: Option<serde_json::Value>,
        message: &str,
        via: &str,
    ) -> Result<String, Error> {
        let project = self.project(team, id).await?;
        if project.kind != ProjectKind::Worker {
            return Err(Error::Invalid("kind"));
        }
        let head = project.head_sha.clone().ok_or(Error::NotFound)?;
        let current = self
            .artifacts
            .read_file(&project.namespace, &project.repo, &head, PROJECT_FILE)
            .await?
            .and_then(|bytes| String::from_utf8(bytes).ok());
        // The entry the project names now; a missing or unreadable project
        // file is rewritten with the starter's entry.
        let entry = current
            .as_deref()
            .and_then(|text| bundle::entry_of(text).ok())
            .unwrap_or_else(|| bundle::DEFAULT_ENTRY.to_owned());
        let mut changes = Vec::new();
        if let Some(source) = source {
            changes.push(FileChange {
                path: entry.clone(),
                content: Some(source.as_bytes().to_vec()),
            });
        }
        if manifest.is_some() || current.is_none() {
            let manifest = manifest.unwrap_or_else(|| serde_json::json!({}));
            changes.push(FileChange {
                path: PROJECT_FILE.into(),
                content: Some(project_file(&entry, &manifest)),
            });
        }
        self.write_and_commit(team, id, by, MAIN, Some(&head), &changes, message, via)
            .await
    }
    /// Create a project with its starter commit and audit record.
    #[tracing::instrument(name = "code_projects.create", skip_all, fields(team_id = %team))]
    pub async fn create(
        &self,
        team: Uuid,
        by: &str,
        kind: ProjectKind,
        name: &str,
    ) -> Result<CodeProject, Error> {
        if name.trim().is_empty()
            || name.chars().count() > 200
            || name.chars().any(char::is_control)
        {
            return Err(Error::Invalid("name"));
        }
        if self.repo.count(team).await? >= MAX_TEAM_PROJECTS {
            return Err(Error::Limit("projects per team"));
        }
        let id = Uuid::now_v7();
        let repo = format!("p-{}", id.simple());
        let files = starter(kind, name);
        self.scanner.scan(&files, "Create project").await?;
        let remote = self.artifacts.create_repo(&self.namespace, &repo).await?;
        let token = match self.artifacts.mint_token(&self.namespace, &repo).await {
            Ok(token) => token,
            Err(error) => {
                let _ = self.artifacts.delete_repo(&self.namespace, &repo).await;
                return Err(error);
            }
        };
        let written = self
            .git
            .write(
                &remote,
                &repo,
                "main",
                None,
                &files,
                "Create project",
                by,
                &token.secret,
            )
            .await;
        if let Err(error) = self
            .artifacts
            .revoke_token(&self.namespace, &token.id)
            .await
        {
            let _ = error;
            tracing::warn!(project_id = %id, "repo token revocation failed");
        }
        let sha = match written {
            Ok(pushed) => pushed.sha,
            Err(error) => {
                let _ = self.artifacts.delete_repo(&self.namespace, &repo).await;
                return Err(error);
            }
        };
        let initial = CodeCommit {
            merged_into: None,
            project_id: id,
            sha: sha.clone(),
            parent_sha: None,
            branch: "main".into(),
            message: "Create project".into(),
            author_user_id: Some(by.into()),
            via: "template".into(),
            created_at: Utc::now(),
        };
        let project = CodeProject {
            id,
            team_id: team,
            kind,
            name: name.into(),
            namespace: self.namespace.clone(),
            repo: repo.clone(),
            default_branch: "main".into(),
            head_sha: Some(sha),
            size_bytes: files
                .iter()
                .filter_map(|file| file.content.as_ref())
                .map(Vec::len)
                .sum::<usize>() as i64,
            created_by: by.into(),
            deleted_at: None,
        };
        if let Err(error) = self.repo.create(&project, &initial).await {
            let _ = self.artifacts.delete_repo(&self.namespace, &repo).await;
            return Err(error);
        }
        // A worker project runs from its first version: the starter.
        let starter_files: SourceFiles = files
            .iter()
            .filter_map(|file| {
                let text = String::from_utf8(file.content.clone()?).ok()?;
                Some((file.path.clone(), SourceContent::Text(text)))
            })
            .collect();
        self.materialize(
            team,
            &project,
            &initial.sha,
            Some(by),
            &initial.message,
            Some(Ok(starter_files)),
            false,
        )
        .await;
        Ok(project)
    }

    /// Active projects belonging to a team.
    #[tracing::instrument(name = "code_projects.list", skip_all, fields(team_id = %team))]
    pub async fn list(&self, team: Uuid) -> Result<Vec<CodeProject>, Error> {
        self.repo.list(team).await
    }

    /// One active project on the verified caller's team.
    #[tracing::instrument(name = "code_projects.get", skip_all, fields(team_id = %team, project_id = %id))]
    pub async fn get(&self, team: Uuid, id: Uuid) -> Result<CodeProject, Error> {
        self.project(team, id).await
    }

    /// A sandbox's read access to one project on the verified caller's
    /// team: its git remote and a read-only token that lives two minutes.
    /// Deleted projects and other teams' projects are `NotFound`. The token
    /// is not revoked here: it is handed to a proxy that is still using it
    /// when this returns, and it expires on its own.
    #[tracing::instrument(name = "code_projects.git_read_access", skip_all, fields(team_id = %team, project_id = %id))]
    pub async fn git_read_access(
        &self,
        team: Uuid,
        id: Uuid,
    ) -> Result<(String, RepoToken), Error> {
        let project = self.project(team, id).await?;
        if project.team_id != team || project.deleted_at.is_some() {
            return Err(Error::NotFound);
        }
        let remote = self
            .artifacts
            .repo_remote(&project.namespace, &project.repo)
            .await?;
        let token = self
            .artifacts
            .mint_read_token(&project.namespace, &project.repo)
            .await?;
        Ok((remote, token))
    }

    async fn project(&self, team: Uuid, id: Uuid) -> Result<CodeProject, Error> {
        self.repo.get(team, id).await?.ok_or(Error::NotFound)
    }

    /// Read a file at a pinned ref or the current main head.
    #[tracing::instrument(name = "code_projects.read_file", skip_all, fields(team_id = %team, project_id = %id))]
    pub async fn read_file(
        &self,
        team: Uuid,
        id: Uuid,
        reference: Option<&str>,
        path: &str,
    ) -> Result<Option<Vec<u8>>, Error> {
        let project = self.project(team, id).await?;
        let reference = reference
            .or(project.head_sha.as_deref())
            .ok_or(Error::NotFound)?;
        self.artifacts
            .read_file(&project.namespace, &project.repo, reference, path)
            .await
    }

    /// Read a tree at a pinned ref or the current main head.
    #[tracing::instrument(name = "code_projects.list_files", skip_all, fields(team_id = %team, project_id = %id))]
    pub async fn list_files(
        &self,
        team: Uuid,
        id: Uuid,
        reference: Option<&str>,
    ) -> Result<serde_json::Value, Error> {
        let project = self.project(team, id).await?;
        let resolved = match reference {
            None | Some("main") => project.head_sha.clone().ok_or(Error::NotFound)?,
            Some(branch) if valid_branch(branch) => self
                .repo
                .branch_head(team, id, branch)
                .await?
                .ok_or(Error::NotFound)?,
            Some(sha) if sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()) => {
                sha.to_owned()
            }
            _ => return Err(Error::Invalid("ref")),
        };
        self.tree_at(&project, &resolved, None).await
    }

    /// List entries under a validated directory prefix.
    #[tracing::instrument(name = "code_projects.list_files_under", skip_all, fields(team_id = %team, project_id = %id))]
    pub async fn list_files_under(
        &self,
        team: Uuid,
        id: Uuid,
        reference: Option<&str>,
        path: Option<&str>,
    ) -> Result<serde_json::Value, Error> {
        let path = path.map(|value| value.trim_end_matches('/'));
        if path.is_some_and(|path| !valid_path(path)) {
            return Err(Error::Invalid("path"));
        }
        let project = self.project(team, id).await?;
        let resolved = match reference {
            None | Some("main") => project.head_sha.clone().ok_or(Error::NotFound)?,
            Some(branch) if valid_branch(branch) => self
                .repo
                .branch_head(team, id, branch)
                .await?
                .ok_or(Error::NotFound)?,
            Some(sha) if sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()) => {
                sha.to_owned()
            }
            _ => return Err(Error::Invalid("ref")),
        };
        self.tree_at(&project, &resolved, path).await
    }

    async fn tree_at(
        &self,
        project: &CodeProject,
        commit_sha: &str,
        path: Option<&str>,
    ) -> Result<serde_json::Value, Error> {
        let commit = self
            .artifacts
            .commit(&project.namespace, &project.repo, commit_sha)
            .await?;
        let mut tree_hash = commit
            .get("treeHash")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Error::Artifacts("commit tree hash missing".into()))?
            .to_owned();
        let mut prefix = String::new();
        for segment in path.into_iter().flat_map(|path| path.split('/')) {
            let tree = self
                .artifacts
                .tree(&project.namespace, &project.repo, &tree_hash)
                .await?;
            let entries = tree
                .as_array()
                .ok_or_else(|| Error::Artifacts("unexpected tree response".into()))?;
            tree_hash = entries
                .iter()
                .find(|entry| {
                    entry.get("name").and_then(serde_json::Value::as_str) == Some(segment)
                        && entry.get("type").and_then(serde_json::Value::as_str) == Some("tree")
                })
                .and_then(|entry| entry.get("hash").and_then(serde_json::Value::as_str))
                .ok_or(Error::NotFound)?
                .to_owned();
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(segment);
        }
        let mut tree = self
            .artifacts
            .tree(&project.namespace, &project.repo, &tree_hash)
            .await?;
        let entries = tree
            .as_array_mut()
            .ok_or_else(|| Error::Artifacts("unexpected tree response".into()))?;
        for entry in entries {
            let name = entry
                .get("name")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| Error::Artifacts("tree entry name missing".into()))?;
            let full_path = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            entry
                .as_object_mut()
                .ok_or_else(|| Error::Artifacts("unexpected tree entry".into()))?
                .insert("path".into(), full_path.into());
        }
        Ok(tree)
    }

    async fn with_token<T>(
        &self,
        project: &CodeProject,
        operation: impl AsyncFnOnce(&str, &str) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let remote = self
            .artifacts
            .repo_remote(&project.namespace, &project.repo)
            .await?;
        let token = self
            .artifacts
            .mint_token(&project.namespace, &project.repo)
            .await?;
        let result = operation(&remote, &token.secret).await;
        // The token expires after 120 seconds if revocation fails. A successful
        // push must still be recorded so the stored head does not fall behind.
        if let Err(error) = self
            .artifacts
            .revoke_token(&project.namespace, &token.id)
            .await
        {
            let _ = error;
            tracing::warn!(project_id = %project.id, "repo token revocation failed");
        }
        result
    }

    /// After the remote refused a push because its head moved: adopt what the
    /// remote holds beyond the stored head (a commit whose audit row was lost),
    /// then answer with the stale-edit conflict naming the true current head.
    async fn stale_after_reconcile(
        &self,
        team: Uuid,
        project: &CodeProject,
        branch: &str,
        remote_head: Option<String>,
    ) -> Error {
        match self.reconcile(team, project, branch).await {
            Ok(current_head) => Error::Conflict { current_head },
            Err(error) => {
                tracing::warn!(project_id = %project.id, %error, "code project reconcile failed");
                Error::Conflict {
                    current_head: remote_head,
                }
            }
        }
    }

    /// Bring the stored head of `branch` up to the remote when the remote
    /// descends from it. Returns the stored head afterwards.
    #[tracing::instrument(name = "code_projects.reconcile", skip_all, fields(team_id = %team, project_id = %project.id), err)]
    async fn reconcile(
        &self,
        team: Uuid,
        project: &CodeProject,
        branch: &str,
    ) -> Result<Option<String>, Error> {
        let Some(known) = self.repo.branch_head(team, project.id, branch).await? else {
            return Ok(None);
        };
        let lineage = self
            .with_token(project, async |remote, token| {
                self.git
                    .remote_lineage(remote, &project.repo, branch, &known, token)
                    .await
            })
            .await?;
        if let Some(lineage) = lineage.filter(|lineage| lineage.head != known) {
            let now = Utc::now();
            let commits: Vec<CodeCommit> = lineage
                .commits
                .iter()
                .zip(0i64..)
                .map(|(commit, offset)| CodeCommit {
                    merged_into: None,
                    project_id: project.id,
                    sha: commit.sha.clone(),
                    parent_sha: commit.parent_sha.clone(),
                    branch: branch.into(),
                    message: commit.message.clone(),
                    author_user_id: None,
                    via: VIA_RECOVERED.into(),
                    // Strictly increasing, so the newest row is the head.
                    created_at: now + chrono::Duration::microseconds(offset),
                })
                .collect();
            let adopted = self
                .repo
                .adopt_remote(
                    team,
                    project.id,
                    branch,
                    &known,
                    &lineage.head,
                    &commits,
                    lineage.tree_bytes.clamp(0, MAX_REPO_BYTES),
                )
                .await?;
            if adopted {
                tracing::warn!(project_id = %project.id, recovered = commits.len(), "adopted pushed commits that had no audit row");
                if branch == MAIN {
                    // Nobody is recorded as its author, so it is not built:
                    // the project says so until the next save.
                    self.materialize(team, project, &lineage.head, None, "", None, false)
                        .await;
                }
            }
        }
        self.repo.branch_head(team, project.id, branch).await
    }

    /// Write files as one commit. A stale base returns the current branch head.
    ///
    /// The push and the record of it run to completion even if the caller
    /// goes away. If the record is still lost (a crash, a database error),
    /// the next write is refused once as stale and adopts the pushed commit.
    #[tracing::instrument(name = "code_projects.write_and_commit", skip_all, fields(team_id = %team, project_id = %id))]
    pub async fn write_and_commit(
        &self,
        team: Uuid,
        id: Uuid,
        by: &str,
        branch: &str,
        base_sha: Option<&str>,
        changes: &[FileChange],
        message: &str,
        via: &str,
    ) -> Result<String, Error> {
        let project = self.project(team, id).await?;
        if !valid_branch(branch) || changes.is_empty() || message.trim().is_empty() {
            return Err(Error::Invalid("commit"));
        }
        if !matches!(via, "chat" | "mcp" | "staff_git" | "template") {
            return Err(Error::Invalid("via"));
        }
        let mut bytes = 0usize;
        for change in changes {
            if !valid_path(&change.path) {
                return Err(Error::Invalid("path"));
            }
            let len = change.content.as_ref().map_or(0, Vec::len);
            if len > MAX_FILE_BYTES {
                return Err(Error::Limit("file size"));
            }
            bytes = bytes.checked_add(len).ok_or(Error::Limit("commit size"))?;
        }
        if bytes > MAX_COMMIT_BYTES {
            return Err(Error::Limit("commit size"));
        }
        self.scanner.scan(changes, message).await?;
        if branch == MAIN {
            self.check_may_change(&project, by).await?;
        }
        // A draft branch takes writes only while its draft is open.
        if branch != MAIN
            && self
                .repo
                .get_draft(team, id, branch)
                .await?
                .is_none_or(|draft| draft.state != "open")
        {
            return Err(Error::NotFound);
        }
        let head = self.repo.branch_head(team, id, branch).await?;
        if head.as_deref() != base_sha {
            return Err(Error::Conflict { current_head: head });
        }
        let this = self.clone();
        let commit = CodeCommit {
            merged_into: None,
            project_id: id,
            sha: String::new(),
            parent_sha: base_sha.map(str::to_owned),
            branch: branch.into(),
            message: message.into(),
            author_user_id: Some(by.into()),
            via: via.into(),
            created_at: Utc::now(),
        };
        let changes = changes.to_vec();
        detached(async move { this.push_write(team, project, commit, changes).await }).await
    }

    async fn push_write(
        self,
        team: Uuid,
        project: CodeProject,
        mut commit: CodeCommit,
        changes: Vec<FileChange>,
    ) -> Result<String, Error> {
        let base = commit.parent_sha.clone();
        let author = commit.author_user_id.clone().unwrap_or_default();
        let builds = commit.branch == MAIN;
        let pushed = self
            .with_token(&project, async |remote, token| {
                let pushed = self
                    .git
                    .write(
                        remote,
                        &project.repo,
                        &commit.branch,
                        base.as_deref(),
                        &changes,
                        &commit.message,
                        &author,
                        token,
                    )
                    .await?;
                let files = self
                    .build_files(&project, builds, remote, &pushed, token)
                    .await;
                Ok((pushed, files))
            })
            .await;
        let (pushed, files) = match pushed {
            Ok(pushed) => pushed,
            Err(Error::Conflict { current_head }) => {
                return Err(self
                    .stale_after_reconcile(team, &project, &commit.branch, current_head)
                    .await);
            }
            Err(error) => return Err(error),
        };
        commit.sha = pushed.sha.clone();
        commit.created_at = Utc::now();
        self.record_pushed(team, &project, &commit, base.as_deref(), pushed.tree_bytes)
            .await?;
        if builds {
            self.materialize(
                team,
                &project,
                &pushed.sha,
                Some(&author),
                &commit.message,
                files,
                false,
            )
            .await;
        }
        Ok(pushed.sha)
    }

    /// The files a build of `pushed` reads, when `project` runs and the
    /// push landed on main. Read with the push's own token.
    async fn build_files(
        &self,
        project: &CodeProject,
        on_main: bool,
        remote: &str,
        pushed: &PushedCommit,
        token: &str,
    ) -> BuildFiles {
        if !on_main || self.runtime_for(project).is_none() {
            return None;
        }
        Some(
            self.git
                .source_files(remote, &project.repo, &pushed.sha, token)
                .await,
        )
    }

    /// Record a commit that is already on the remote.
    async fn record_pushed(
        &self,
        team: Uuid,
        project: &CodeProject,
        commit: &CodeCommit,
        expected: Option<&str>,
        tree_bytes: i64,
    ) -> Result<(), Error> {
        let recorded = self
            .repo
            .record_commit(team, commit, expected, tree_bytes)
            .await
            .inspect_err(|error| {
                tracing::error!(project_id = %project.id, %error, "pushed commit not recorded; the next write adopts it");
            })?;
        if !recorded {
            return Err(Error::Conflict {
                current_head: self
                    .repo
                    .branch_head(team, project.id, &commit.branch)
                    .await?,
            });
        }
        if tree_bytes >= MAX_REPO_BYTES * 4 / 5 {
            tracing::warn!(project_id = %project.id, tree_bytes, "repository nearing size limit");
        }
        Ok(())
    }

    /// Audit records, newest first.
    #[tracing::instrument(name = "code_projects.history", skip_all, fields(team_id = %team, project_id = %id))]
    pub async fn history(
        &self,
        team: Uuid,
        id: Uuid,
        reference: Option<&str>,
        limit: i64,
    ) -> Result<Vec<CodeCommit>, Error> {
        self.project(team, id).await?;
        self.repo
            .history(team, id, reference, limit.clamp(1, 100))
            .await
    }

    /// The current head of one of the project's branches, such as the
    /// draft version a person is looking at before they use it.
    pub async fn branch_head(
        &self,
        team: Uuid,
        id: Uuid,
        branch: &str,
    ) -> Result<Option<String>, Error> {
        self.project(team, id).await?;
        if !valid_branch(branch) {
            return Err(Error::Invalid("branch"));
        }
        self.repo.branch_head(team, id, branch).await
    }

    /// Open drafts of a project the team may read.
    pub async fn list_drafts(&self, team: Uuid, id: Uuid) -> Result<Vec<CodeDraft>, Error> {
        self.project(team, id).await?;
        self.repo.list_drafts(team, id).await
    }

    /// Unified diff between two commits of a team-owned project.
    #[tracing::instrument(name = "code_projects.diff", skip_all, fields(team_id = %team, project_id = %id))]
    pub async fn diff(&self, team: Uuid, id: Uuid, from: &str, to: &str) -> Result<String, Error> {
        self.diff_paths(team, id, from, to, &[]).await
    }

    #[tracing::instrument(name = "code_projects.diff_paths", skip_all, fields(team_id = %team, project_id = %id))]
    pub async fn diff_paths(
        &self,
        team: Uuid,
        id: Uuid,
        from: &str,
        to: &str,
        paths: &[String],
    ) -> Result<String, Error> {
        if paths.len() > 100 || paths.iter().any(|path| !valid_path(path)) {
            return Err(Error::Invalid("paths"));
        }
        let project = self.project(team, id).await?;
        let diff = self
            .with_token(&project, async |remote, token| {
                self.git
                    .diff(remote, &project.repo, from, to, paths, token)
                    .await
            })
            .await?;
        if diff.len() > 1024 * 1024 {
            return Err(Error::Limit("diff size"));
        }
        Ok(diff)
    }

    /// Export one tree as zip, or all history as a Git bundle.
    #[tracing::instrument(name = "code_projects.export", skip_all, fields(team_id = %team, project_id = %id))]
    pub async fn export(
        &self,
        team: Uuid,
        id: Uuid,
        reference: Option<&str>,
        format: &str,
    ) -> Result<Vec<u8>, Error> {
        if !matches!(format, "zip" | "bundle") {
            return Err(Error::Invalid("format"));
        }
        let project = self.project(team, id).await?;
        let resolved = match reference {
            None | Some("main") => project.head_sha.clone().ok_or(Error::NotFound)?,
            Some(sha) if sha.len() == 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit()) => {
                sha.to_owned()
            }
            Some(branch) if valid_branch(branch) => self
                .repo
                .branch_head(team, id, branch)
                .await?
                .ok_or(Error::NotFound)?,
            _ => return Err(Error::Invalid("ref")),
        };
        self.with_token(&project, async |remote, token| {
            self.git
                .export(remote, &project.repo, &resolved, format, token)
                .await
        })
        .await
    }

    /// Restore an earlier tree with a new commit, preserving history.
    #[tracing::instrument(name = "code_projects.restore", skip_all, fields(team_id = %team, project_id = %id))]
    pub async fn restore(
        &self,
        team: Uuid,
        id: Uuid,
        by: &str,
        restore_sha: &str,
        base_sha: &str,
        message: &str,
    ) -> Result<String, Error> {
        let project = self.project(team, id).await?;
        if message.trim().is_empty() {
            return Err(Error::Invalid("message"));
        }
        self.check_may_change(&project, by).await?;
        let head = self.repo.branch_head(team, id, MAIN).await?;
        if head.as_deref() != Some(base_sha) {
            return Err(Error::Conflict { current_head: head });
        }
        let this = self.clone();
        let commit = CodeCommit {
            merged_into: None,
            project_id: id,
            sha: String::new(),
            parent_sha: Some(base_sha.into()),
            branch: MAIN.into(),
            message: message.into(),
            author_user_id: Some(by.into()),
            via: "restore".into(),
            created_at: Utc::now(),
        };
        let restore_sha = restore_sha.to_owned();
        detached(async move { this.push_restore(team, project, commit, restore_sha).await }).await
    }

    async fn push_restore(
        self,
        team: Uuid,
        project: CodeProject,
        mut commit: CodeCommit,
        restore_sha: String,
    ) -> Result<String, Error> {
        let base = commit.parent_sha.clone().unwrap_or_default();
        let author = commit.author_user_id.clone().unwrap_or_default();
        let pushed = self
            .with_token(&project, async |remote, token| {
                let pushed = self
                    .git
                    .restore(
                        remote,
                        &project.repo,
                        MAIN,
                        &base,
                        &restore_sha,
                        &commit.message,
                        &author,
                        token,
                    )
                    .await?;
                let files = self
                    .build_files(&project, true, remote, &pushed, token)
                    .await;
                Ok((pushed, files))
            })
            .await;
        let (pushed, files) = match pushed {
            Ok(pushed) => pushed,
            Err(Error::Conflict { current_head }) => {
                return Err(self
                    .stale_after_reconcile(team, &project, MAIN, current_head)
                    .await);
            }
            Err(error) => return Err(error),
        };
        commit.sha = pushed.sha.clone();
        commit.created_at = Utc::now();
        self.record_pushed(team, &project, &commit, Some(&base), pushed.tree_bytes)
            .await?;
        self.materialize(
            team,
            &project,
            &pushed.sha,
            Some(&author),
            &commit.message,
            files,
            false,
        )
        .await;
        Ok(pushed.sha)
    }

    /// Open a draft from the current main head.
    #[tracing::instrument(name = "code_projects.create_draft", skip_all, fields(team_id = %team, project_id = %id))]
    pub async fn create_draft(&self, team: Uuid, id: Uuid, by: &str) -> Result<CodeDraft, Error> {
        let project = self.project(team, id).await?;
        let base = project.head_sha.clone().ok_or(Error::NotFound)?;
        let draft_id = Uuid::now_v7().simple().to_string();
        let branch = format!("draft/{}", &draft_id[20..]);
        self.with_token(&project, async |remote, token| {
            self.git
                .create_branch(remote, &project.repo, &branch, &base, token)
                .await
        })
        .await?;
        let draft = CodeDraft {
            project_id: id,
            branch,
            base_sha: base,
            created_by: by.into(),
            state: "open".into(),
        };
        if let Err(error) = self.repo.create_draft(team, &draft).await {
            let cleanup = self
                .with_token(&project, async |remote, token| {
                    self.git
                        .delete_branch(remote, &project.repo, &draft.branch, token)
                        .await
                })
                .await;
            if let Err(cleanup_error) = cleanup {
                let _ = cleanup_error;
                tracing::warn!(project_id = %id, "draft branch cleanup failed");
            }
            return Err(error);
        }
        Ok(draft)
    }

    /// Open a draft only from the current main head, so it can merge safely.
    pub async fn create_draft_from(
        &self,
        team: Uuid,
        id: Uuid,
        by: &str,
        reference: Option<&str>,
    ) -> Result<CodeDraft, Error> {
        if let Some(reference) = reference {
            let project = self.project(team, id).await?;
            if reference != "main" && project.head_sha.as_deref() != Some(reference) {
                return Err(Error::Conflict {
                    current_head: project.head_sha,
                });
            }
        }
        self.create_draft(team, id, by).await
    }

    /// Fast-forward a draft into main if main has not moved.
    #[tracing::instrument(name = "code_projects.merge_draft", skip_all, fields(team_id = %team, project_id = %id))]
    ///
    /// `by` is the person using the draft. For a project that runs, they
    /// vouch for everything in it: the version it becomes is theirs.
    ///
    /// `expected_head` is the draft version the person looked at. Anyone on
    /// the team may write to a draft, so a draft that moved since is
    /// refused with its head now, and nothing lands unseen.
    pub async fn merge_draft(
        &self,
        team: Uuid,
        id: Uuid,
        by: &str,
        branch: &str,
        expected_head: &str,
    ) -> Result<String, Error> {
        let project = self.project(team, id).await?;
        let draft = self
            .repo
            .get_draft(team, id, branch)
            .await?
            .ok_or(Error::NotFound)?;
        match draft.state.as_str() {
            "open" => {}
            // Said plainly: the caller can see this project and its draft.
            "merged" => return Err(Error::DraftMerged),
            _ => return Err(Error::NotFound),
        }
        if project.head_sha.as_deref() != Some(&draft.base_sha) {
            return Err(Error::MainMoved {
                current_head: project.head_sha,
            });
        }
        self.check_may_change(&project, by).await?;
        let draft_head = self.repo.branch_head(team, id, branch).await?;
        if draft_head.as_deref() != Some(expected_head) {
            return Err(Error::Conflict {
                current_head: draft_head,
            });
        }
        let this = self.clone();
        let branch = branch.to_owned();
        let by = by.to_owned();
        let expected_head = expected_head.to_owned();
        detached(async move {
            this.push_merge(team, project, branch, draft.base_sha, expected_head, by)
                .await
        })
        .await
    }

    async fn push_merge(
        self,
        team: Uuid,
        project: CodeProject,
        branch: String,
        base_sha: String,
        expected_head: String,
        by: String,
    ) -> Result<String, Error> {
        let pushed = self
            .with_token(&project, async |remote, token| {
                let pushed = self
                    .git
                    .merge_fast_forward(
                        remote,
                        &project.repo,
                        &branch,
                        &base_sha,
                        &expected_head,
                        token,
                    )
                    .await?;
                let files = self
                    .build_files(&project, true, remote, &pushed, token)
                    .await;
                Ok((pushed, files))
            })
            .await;
        let (pushed, files) = match pushed {
            Ok(pushed) => pushed,
            Err(Error::Conflict { current_head }) => {
                return Err(self
                    .stale_after_reconcile(team, &project, MAIN, current_head)
                    .await);
            }
            Err(error) => return Err(error),
        };
        // One transaction moves main and closes the draft.
        let merged = self
            .repo
            .fast_forward_draft(
                team,
                project.id,
                &branch,
                &base_sha,
                &pushed.sha,
                pushed.tree_bytes,
            )
            .await
            .inspect_err(|error| {
                tracing::error!(project_id = %project.id, %error, "merged draft not recorded; the next write adopts it");
            })?;
        if !merged {
            return Err(Error::Conflict {
                current_head: self.repo.branch_head(team, project.id, MAIN).await?,
            });
        }
        self.materialize(
            team,
            &project,
            &pushed.sha,
            Some(&by),
            "Used a draft",
            files,
            true,
        )
        .await;
        Ok(pushed.sha)
    }

    /// Drop an open draft and its branch.
    #[tracing::instrument(name = "code_projects.drop_draft", skip_all, fields(team_id = %team, project_id = %id))]
    pub async fn drop_draft(&self, team: Uuid, id: Uuid, branch: &str) -> Result<(), Error> {
        let project = self.project(team, id).await?;
        let draft = self
            .repo
            .get_draft(team, id, branch)
            .await?
            .ok_or(Error::NotFound)?;
        if draft.state != "open" {
            return Err(Error::NotFound);
        }
        self.with_token(&project, async |remote, token| {
            self.git
                .delete_branch(remote, &project.repo, branch, token)
                .await
        })
        .await?;
        self.repo.set_draft_state(team, id, branch, "dropped").await
    }

    /// Revoke open tokens and mark a project deleted for the 30-day purge window.
    #[tracing::instrument(name = "code_projects.soft_delete", skip_all, fields(team_id = %team, project_id = %id))]
    pub async fn soft_delete(&self, team: Uuid, id: Uuid, by: &str) -> Result<(), Error> {
        let project = self.project(team, id).await?;
        if !self.repo.can_delete(team, by).await? {
            return Err(Error::Forbidden);
        }
        for token_id in self
            .artifacts
            .list_tokens(&project.namespace, &project.repo)
            .await?
        {
            self.artifacts
                .revoke_token(&project.namespace, &token_id)
                .await?;
        }
        if !self.repo.soft_delete(team, id).await? {
            return Err(Error::NotFound);
        }
        Ok(())
    }
}

/// A worker project's `amalgament.json`: what the app may reach and where
/// its code starts.
fn project_file(entry: &str, manifest: &serde_json::Value) -> Vec<u8> {
    let file = serde_json::json!({"kind": "worker", "entry": entry, "manifest": manifest});
    let mut text = serde_json::to_string_pretty(&file).unwrap_or_else(|_| file.to_string());
    text.push('\n');
    text.into_bytes()
}

fn starter(kind: ProjectKind, name: &str) -> Vec<FileChange> {
    let (entry, source) = match kind {
        ProjectKind::Worker => (
            bundle::DEFAULT_ENTRY,
            "// What this app does when it runs. `input` is what the run was given;\n// `worker` reaches the data named in amalgament.json.\nexport async function main({ input, worker }) {\n  return { received: input ?? null };\n}\n",
        ),
        ProjectKind::InternalApp => (
            "app/index.html",
            "<!doctype html><html><body><div id=\"app\"></div><script src=\"main.js\"></script></body></html>\n",
        ),
        ProjectKind::ExternalApp => (
            "site/index.html",
            "<!doctype html><html><body><div id=\"app\"></div></body></html>\n",
        ),
        ProjectKind::Site => (
            "site/index.html",
            "<!doctype html><html><body></body></html>\n",
        ),
    };
    let mut files = vec![
        FileChange {
            path: "amalgament.json".into(),
            content: Some(if kind == ProjectKind::Worker {
                project_file(
                    entry,
                    &serde_json::json!({"reads": [], "writes": [], "connections": []}),
                )
            } else {
                serde_json::json!({"kind": kind.as_str(), "entry_points": {"main": entry}, "manifest": {}})
                    .to_string()
                    .into_bytes()
            }),
        },
        FileChange {
            path: "README.md".into(),
            content: Some(format!("# {name}\n").into_bytes()),
        },
        FileChange {
            path: entry.into(),
            content: Some(source.as_bytes().to_vec()),
        },
    ];
    if kind == ProjectKind::InternalApp {
        files.extend([
            FileChange {
                path: "app/style.css".into(),
                content: Some(b"body { margin: 0; }\n".to_vec()),
            },
            FileChange {
                path: "app/main.js".into(),
                content: Some(
                    b"document.getElementById('app').textContent = 'New app';\n".to_vec(),
                ),
            },
            FileChange {
                path: "app/queries.json".into(),
                content: Some(b"{}\n".to_vec()),
            },
        ]);
    }
    files
}

fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        // No control characters or Unicode line breaks: a path is shown in
        // messages and listings, and must stay on one line.
        && !path
            .chars()
            .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != ".." && part != ".git")
}
fn valid_branch(branch: &str) -> bool {
    branch == "main"
        || branch.strip_prefix("draft/").is_some_and(|suffix| {
            !suffix.is_empty()
                && suffix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}
