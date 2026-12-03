//! Capabilities required by the domain service.

use super::bundle::SourceFiles;
use super::models::{CodeCommit, CodeDraft, CodeProject, CodeProjectError, FileChange};
use async_trait::async_trait;
use uuid::Uuid;

/// Cloudflare Artifacts control plane and read operations.
#[async_trait]
pub trait ArtifactsRepoPort: Send + Sync {
    async fn create_repo(&self, namespace: &str, repo: &str) -> Result<String, CodeProjectError>;
    async fn repo_remote(&self, namespace: &str, repo: &str) -> Result<String, CodeProjectError>;
    async fn delete_repo(&self, namespace: &str, repo: &str) -> Result<(), CodeProjectError>;
    async fn mint_token(&self, namespace: &str, repo: &str) -> Result<RepoToken, CodeProjectError>;
    /// A read-only token for one repository: clone and fetch, never push.
    /// Refused by default, so an adapter must opt in to hand one out.
    async fn mint_read_token(
        &self,
        _namespace: &str,
        _repo: &str,
    ) -> Result<RepoToken, CodeProjectError> {
        Err(CodeProjectError::Artifacts(
            "read-only tokens are not supported".into(),
        ))
    }
    async fn revoke_token(&self, namespace: &str, token_id: &str) -> Result<(), CodeProjectError>;
    async fn list_tokens(
        &self,
        namespace: &str,
        repo: &str,
    ) -> Result<Vec<String>, CodeProjectError>;
    async fn read_file(
        &self,
        namespace: &str,
        repo: &str,
        reference: &str,
        path: &str,
    ) -> Result<Option<Vec<u8>>, CodeProjectError>;
    async fn tree(
        &self,
        namespace: &str,
        repo: &str,
        reference: &str,
    ) -> Result<serde_json::Value, CodeProjectError>;
    async fn log(
        &self,
        namespace: &str,
        repo: &str,
        reference: &str,
        limit: u32,
    ) -> Result<serde_json::Value, CodeProjectError>;
    async fn commit(
        &self,
        namespace: &str,
        repo: &str,
        sha: &str,
    ) -> Result<serde_json::Value, CodeProjectError>;
    async fn blob(
        &self,
        namespace: &str,
        repo: &str,
        sha: &str,
    ) -> Result<Vec<u8>, CodeProjectError>;
}

/// Short-lived repo-scoped token; its text must never be logged.
pub struct RepoToken {
    pub id: String,
    pub secret: zeroize::Zeroizing<String>,
}

/// Scans new file paths and content, and the version message, before any
/// commit can be written.
#[async_trait]
pub trait SecretScanPort: Send + Sync {
    async fn scan(&self, changes: &[FileChange], message: &str) -> Result<(), CodeProjectError>;
}

/// A commit that reached the remote, with the size of the files it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushedCommit {
    pub sha: String,
    /// Sum of the blob sizes in the commit's tree.
    pub tree_bytes: i64,
}

/// One remote commit the metadata does not know yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCommit {
    pub sha: String,
    pub parent_sha: Option<String>,
    pub message: String,
}

/// What a branch holds on the remote beyond a known commit, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteLineage {
    pub head: String,
    pub commits: Vec<RemoteCommit>,
    /// Sum of the blob sizes in the head's tree.
    pub tree_bytes: i64,
}

/// Git data-plane writes and local diff operations. Every write refuses,
/// before it pushes, a tree larger than the repository size limit.
#[async_trait]
pub trait GitWriterPort: Send + Sync {
    /// The remote branch's commits after `known`, or `None` when the remote
    /// head does not descend from `known` (or the branch is gone).
    async fn remote_lineage(
        &self,
        remote: &str,
        repo: &str,
        branch: &str,
        known: &str,
        token: &str,
    ) -> Result<Option<RemoteLineage>, CodeProjectError>;
    /// Build a server-side zip of one tree or a full-history bundle.
    async fn export(
        &self,
        remote: &str,
        repo: &str,
        reference: &str,
        format: &str,
        token: &str,
    ) -> Result<Vec<u8>, CodeProjectError>;
    async fn write(
        &self,
        remote: &str,
        repo: &str,
        branch: &str,
        base_sha: Option<&str>,
        changes: &[FileChange],
        message: &str,
        author: &str,
        token: &str,
    ) -> Result<PushedCommit, CodeProjectError>;
    async fn restore(
        &self,
        remote: &str,
        repo: &str,
        branch: &str,
        base_sha: &str,
        restore_sha: &str,
        message: &str,
        author: &str,
        token: &str,
    ) -> Result<PushedCommit, CodeProjectError>;
    async fn diff(
        &self,
        remote: &str,
        repo: &str,
        from: &str,
        to: &str,
        paths: &[String],
        token: &str,
    ) -> Result<String, CodeProjectError>;
    async fn create_branch(
        &self,
        remote: &str,
        repo: &str,
        branch: &str,
        base_sha: &str,
        token: &str,
    ) -> Result<(), CodeProjectError>;
    /// Fast-forward main to the draft, but only while the draft's head on
    /// the remote is still `expected_head`: what was reviewed is what lands.
    async fn merge_fast_forward(
        &self,
        remote: &str,
        repo: &str,
        draft: &str,
        base_sha: &str,
        expected_head: &str,
        token: &str,
    ) -> Result<PushedCommit, CodeProjectError>;
    async fn delete_branch(
        &self,
        remote: &str,
        repo: &str,
        branch: &str,
        token: &str,
    ) -> Result<(), CodeProjectError>;
    /// The files of the tree at commit `sha` that a build needs: the
    /// project file, the entry it names and what that imports, read from the
    /// cache (fetched first when the commit is not there yet). A file too
    /// large to be built is listed without its content.
    async fn source_files(
        &self,
        _remote: &str,
        _repo: &str,
        _sha: &str,
        _token: &str,
    ) -> Result<SourceFiles, CodeProjectError> {
        Ok(SourceFiles::new())
    }
}

/// One version of a worker project, built and ready to run.
#[derive(Debug, Clone)]
pub struct WorkerBuild {
    /// The commit on main it was built from.
    pub commit_sha: String,
    /// Who made the change that landed it.
    pub author: String,
    /// The change's message.
    pub note: String,
    /// Whether it landed by using a draft, whose commits others may have
    /// written: the person who used it did not write it.
    pub merged: bool,
    /// The single ES module.
    pub source: String,
    /// Lower-case hex SHA-256 of `source`.
    pub bundle_sha256: String,
    /// The manifest as the project file states it, not yet checked.
    pub manifest: serde_json::Value,
}

/// What runs a project of kind worker: the host's workers. Object-safe so
/// the composition root hands over an adapter; a host without one (workers
/// switched off) leaves worker projects as storage only.
#[async_trait]
pub trait WorkerRuntimePort: Send + Sync {
    /// Make `build` the next version of the project's worker, creating the
    /// worker on the creator's first save. `Err` is a plain reason the
    /// version cannot run; the worker then stays as it was.
    async fn materialize(&self, project: &CodeProject, build: WorkerBuild) -> Result<(), String>;
    /// Whether `user` may change what the project runs: the project's
    /// creator until its worker exists, then whoever may edit that worker.
    async fn may_change(&self, project: &CodeProject, user: &str)
    -> Result<bool, CodeProjectError>;
    /// The worker built from the project, if one exists.
    async fn worker_of(&self, project_id: Uuid) -> Result<Option<Uuid>, CodeProjectError>;
}

/// Team-scoped persistence. Callers pass the team on every lookup and mutation.
#[async_trait]
pub trait CodeProjectRepo: Send + Sync {
    async fn can_delete(&self, team: Uuid, user: &str) -> Result<bool, CodeProjectError>;
    async fn count(&self, team: Uuid) -> Result<i64, CodeProjectError>;
    async fn create(
        &self,
        project: &CodeProject,
        initial: &CodeCommit,
    ) -> Result<(), CodeProjectError>;
    async fn list(&self, team: Uuid) -> Result<Vec<CodeProject>, CodeProjectError>;
    async fn get(&self, team: Uuid, id: Uuid) -> Result<Option<CodeProject>, CodeProjectError>;
    async fn branch_head(
        &self,
        team: Uuid,
        id: Uuid,
        branch: &str,
    ) -> Result<Option<String>, CodeProjectError>;
    /// Record a pushed commit if the branch head is still `expected` (or is
    /// already this commit, adopted by a concurrent recovery). `tree_bytes`
    /// becomes the project size when the branch is main. A draft branch must
    /// still be open.
    async fn record_commit(
        &self,
        team: Uuid,
        commit: &CodeCommit,
        expected: Option<&str>,
        tree_bytes: i64,
    ) -> Result<bool, CodeProjectError>;
    /// Adopt remote commits whose audit rows were lost: insert the missing
    /// rows and, for main, move the stored head from `expected` to
    /// `new_head`. A draft whose head became main is marked merged.
    async fn adopt_remote(
        &self,
        team: Uuid,
        id: Uuid,
        branch: &str,
        expected: &str,
        new_head: &str,
        commits: &[CodeCommit],
        tree_bytes: i64,
    ) -> Result<bool, CodeProjectError>;
    async fn history(
        &self,
        team: Uuid,
        id: Uuid,
        reference: Option<&str>,
        limit: i64,
    ) -> Result<Vec<CodeCommit>, CodeProjectError>;
    async fn create_draft(&self, team: Uuid, draft: &CodeDraft) -> Result<(), CodeProjectError>;
    async fn list_drafts(&self, team: Uuid, id: Uuid) -> Result<Vec<CodeDraft>, CodeProjectError>;
    async fn get_draft(
        &self,
        team: Uuid,
        id: Uuid,
        branch: &str,
    ) -> Result<Option<CodeDraft>, CodeProjectError>;
    async fn set_draft_state(
        &self,
        team: Uuid,
        id: Uuid,
        branch: &str,
        state: &str,
    ) -> Result<(), CodeProjectError>;
    /// Move main to an open draft's head and mark the draft merged, in one
    /// transaction.
    async fn fast_forward_draft(
        &self,
        team: Uuid,
        id: Uuid,
        branch: &str,
        expected_main: &str,
        new_head: &str,
        tree_bytes: i64,
    ) -> Result<bool, CodeProjectError>;
    async fn soft_delete(&self, team: Uuid, id: Uuid) -> Result<bool, CodeProjectError>;
    /// Record why the project's newest main version cannot run, or clear it
    /// (`None`) when that version runs.
    async fn set_run_blocked(
        &self,
        _team: Uuid,
        _id: Uuid,
        _reason: Option<&str>,
    ) -> Result<(), CodeProjectError> {
        Ok(())
    }
    /// Hold the project's build lock until the returned guard is dropped,
    /// so two hosts never decide what the same project runs at once.
    /// Waiting for it must not hold a database connection.
    async fn lock_builds(
        &self,
        _id: Uuid,
    ) -> Result<Box<dyn std::any::Any + Send>, CodeProjectError> {
        Ok(Box::new(()))
    }
    /// Why the project's newest main version cannot run, if it cannot.
    async fn run_blocked(
        &self,
        _team: Uuid,
        _id: Uuid,
    ) -> Result<Option<String>, CodeProjectError> {
        Ok(None)
    }
}
