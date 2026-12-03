//! Which SDK operations a session program asks about under Ask first, so a
//! program's `macro.routines.create` waits for the owner's card the way the
//! in-app `CreateRoutine` tool does (owner decision, 2026-11-20: with Ask
//! first on, the AI asks before anything that creates or changes things).
//!
//! The bootstrap is handed the operations that may change something and,
//! until the owner approved this program's changes in this run, asks the
//! agent harness before sending one (`bootstrap.mjs`, `askFirst`). The
//! harness decides whether the owner is asked at all: only in the owner's
//! own turn, only when they chose Ask first, and never for SQL that only
//! reads. Deletes keep their own, per-call card ([`super::deletes`]).

use serde_json::Value;

use super::deletes::QUERY_DATABASES;
use super::operations::Operation;

/// Route segments under `/agent-sessions/{id}/` that are code mode's own
/// machinery, not changes a person is asked about: presenting a view or a
/// review (a review is itself the person's card), opening something in the
/// app, and an execution's own calls (connected-app calls ask through the
/// egress per call, and the ask itself).
const CODE_MODE_ROUTES: [&str; 4] = ["views", "ui-commands", "reviews", "code-executions"];

/// Operations the catalog counts as writes (they are not `GET`s, so a dry
/// run skips them) that only work something out and save nothing: the
/// in-app AI's lookups and generations, which change nothing a person made.
pub(crate) const SAVES_NOTHING: [&str; 11] = [
    "agent-harness.agentSessionsForPullRequest",
    "agent-harness.agentSessionsForPullRequests",
    "agent-harness.classify",
    "agent-harness.discoverAgentCapabilitiesHandler",
    "agent-harness.extract",
    "agent-harness.loadAgentModelsHandler",
    "agent-harness.warmAgentSessionHandler",
    "cognition.fetchWebPage",
    "cognition.generateDatabaseQuery",
    "cognition.searchWeb",
    "cognition.structuredCompletion",
];

/// Whether a session program asks the harness before sending `key`
/// (`operation`) under Ask first: it may change something, saves something,
/// and is not code mode's own machinery.
#[must_use]
pub fn asks_first(key: &str, operation: &Operation) -> bool {
    operation.write && !SAVES_NOTHING.contains(&key) && !code_mode_route(&operation.path)
}

/// SQL statements that only read, by their first word; the same list
/// `agent_egress`'s Ask first reads `QueryDatabase` with.
const READING_SQL: [&str; 6] = ["SELECT", "WITH", "EXPLAIN", "SHOW", "DESCRIBE", "VALUES"];

/// SQL words that change something wherever they appear (`INTO` catches
/// `SELECT ... INTO`); the same list `agent_egress` uses.
const CHANGING_SQL: [&str; 17] = [
    "INSERT", "UPDATE", "DELETE", "DROP", "ALTER", "CREATE", "TRUNCATE", "MERGE", "GRANT",
    "REVOKE", "COPY", "CALL", "ATTACH", "DETACH", "VACUUM", "INTO", "PRAGMA",
];

/// Whether a request to `key`, an operation [`asks_first`] names, with JSON
/// `body` changes something: every one does but a `queryDatabases` whose SQL
/// only reads. SQL that cannot be read changes, so it asks.
#[must_use]
pub fn changes_request(key: &str, body: Option<&Value>) -> bool {
    if key != QUERY_DATABASES {
        return true;
    }
    !body
        .and_then(|body| body.get("sql"))
        .and_then(Value::as_str)
        .is_some_and(sql_reads_only)
}

/// Every statement starts with a reading word and no changing word appears.
fn sql_reads_only(sql: &str) -> bool {
    let words = |text: &str| -> Vec<String> {
        text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|word| !word.is_empty())
            .map(str::to_ascii_uppercase)
            .collect()
    };
    let statements: Vec<Vec<String>> = sql
        .split(';')
        .map(words)
        .filter(|statement| !statement.is_empty())
        .collect();
    !statements.is_empty()
        && statements.iter().all(|statement| {
            statement
                .first()
                .is_some_and(|first| READING_SQL.contains(&first.as_str()))
                && !statement
                    .iter()
                    .any(|word| CHANGING_SQL.contains(&word.as_str()))
        })
}

/// Whether `path` is one of [`CODE_MODE_ROUTES`] under a session.
fn code_mode_route(path: &str) -> bool {
    let mut segments = path.trim_start_matches('/').split('/');
    segments.next() == Some("agent-sessions")
        && segments.next().is_some()
        && segments
            .next()
            .is_some_and(|segment| CODE_MODE_ROUTES.contains(&segment))
}

#[cfg(test)]
mod test;
