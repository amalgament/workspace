//! How a session's `repo_url` names a code project instead of a GitHub
//! repository: `code-project:<uuid>`.
//!
//! Written where a sandboxed coder session opens on a project (the app's
//! `repoUrl`, the coding-agent tools' `code_project_id`), read back by the
//! harness to choose the project and by the egress to pin the session's git
//! to it. One reading, here, so the two can never disagree.

use uuid::Uuid;

/// The prefix of a code project's `repo_url`.
pub const CODE_PROJECT_SOURCE_PREFIX: &str = "code-project:";

/// The `repo_url` a session working on code project `project` stores.
pub fn code_project_source_url(project: Uuid) -> String {
    format!("{CODE_PROJECT_SOURCE_PREFIX}{project}")
}

/// The code project a stored or requested `repo_url` names, if it names
/// one. Only the exact form [`code_project_source_url`] writes is accepted.
pub fn parse_code_project_source(repo_url: &str) -> Option<Uuid> {
    let id = repo_url.strip_prefix(CODE_PROJECT_SOURCE_PREFIX)?;
    let parsed = Uuid::parse_str(id).ok()?;
    (code_project_source_url(parsed) == repo_url).then_some(parsed)
}
