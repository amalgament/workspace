//! Project identity, audit records, commands and limits.

use chrono::{DateTime, Utc};
use uuid::Uuid;

/// Largest accepted file content.
pub const MAX_FILE_BYTES: usize = 5 * 1024 * 1024;
/// Largest payload in one commit.
pub const MAX_COMMIT_BYTES: usize = 8 * 1024 * 1024;
/// Largest project repository.
pub const MAX_REPO_BYTES: i64 = 100 * 1024 * 1024;
/// Largest number of active projects on a team.
pub const MAX_TEAM_PROJECTS: i64 = 200;

/// The supported project layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectKind {
    Worker,
    InternalApp,
    ExternalApp,
    Site,
}
impl ProjectKind {
    /// Database representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Worker => "worker",
            Self::InternalApp => "internal_app",
            Self::ExternalApp => "external_app",
            Self::Site => "site",
        }
    }
    /// Parse a stored kind.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "worker" => Some(Self::Worker),
            "internal_app" => Some(Self::InternalApp),
            "external_app" => Some(Self::ExternalApp),
            "site" => Some(Self::Site),
            _ => None,
        }
    }
}

/// One team's repository-backed project.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CodeProject {
    pub id: Uuid,
    pub team_id: Uuid,
    pub kind: ProjectKind,
    pub name: String,
    pub namespace: String,
    pub repo: String,
    pub default_branch: String,
    pub head_sha: Option<String>,
    pub size_bytes: i64,
    pub created_by: String,
    pub deleted_at: Option<DateTime<Utc>>,
}

/// Whether and how a project runs. Both are empty for a project that is
/// storage only (not a worker project, or running is switched off).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct ProjectRunState {
    /// The worker the project runs as, once it has one.
    pub worker_id: Option<Uuid>,
    /// Why the newest main version cannot run, in plain words. The version
    /// before it, if any, is still the one that runs.
    pub cant_run_reason: Option<String>,
}

/// A single file replacement or deletion.
#[derive(Debug, Clone)]
pub struct FileChange {
    pub path: String,
    pub content: Option<Vec<u8>>,
}

/// One recorded commit.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CodeCommit {
    pub project_id: Uuid,
    pub sha: String,
    pub parent_sha: Option<String>,
    pub branch: String,
    pub message: String,
    /// The person who wrote it. Empty only for a `recovered` commit, whose
    /// audit row was lost after the push and adopted later.
    pub author_user_id: Option<String>,
    pub via: String,
    pub created_at: DateTime<Utc>,
    /// `main` for a commit written on a draft that was since merged, so a
    /// reader can tell it is on main although `branch` still names the
    /// draft. Read from the draft's state, never stored with the commit;
    /// when and by whom the draft was merged is not recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merged_into: Option<String>,
}

/// A project draft branch.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CodeDraft {
    pub project_id: Uuid,
    pub branch: String,
    pub base_sha: String,
    pub created_by: String,
    pub state: String,
}

/// Error returned by a code project use case.
#[derive(Debug, thiserror::Error)]
pub enum CodeProjectError {
    #[error("project not found")]
    NotFound,
    /// The draft named was merged into main before this call.
    #[error("this draft was already merged")]
    DraftMerged,
    #[error("permission denied")]
    Forbidden,
    /// The branch is no longer at the sha the caller named.
    #[error("the branch has moved since the sha you gave; {}", head_now(.current_head.as_deref()))]
    Conflict { current_head: Option<String> },
    /// Main gained versions after the draft was opened, so the draft cannot
    /// fast-forward into it.
    #[error("main has moved since this draft was opened; {}", head_now(.current_head.as_deref()))]
    MainMoved { current_head: Option<String> },
    #[error("project limit exceeded: {0}")]
    Limit(&'static str),
    #[error("invalid input: {0}")]
    Invalid(&'static str),
    #[error("storage failed: {0}")]
    Storage(String),
    #[error("artifacts failed: {0}")]
    Artifacts(String),
    #[error("git failed: {0}")]
    Git(String),
}

/// Where the branch is now, for a caller that reads the sha out of the text.
fn head_now(head: Option<&str>) -> String {
    match head {
        Some(sha) => format!("current head: {sha}"),
        None => "there is no current head".to_owned(),
    }
}
