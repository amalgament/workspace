//! Deletes always ask (owner decision, 2026-11-19).
//!
//! A call on Macro's own server that deletes something waits for the
//! session owner's approval in every turn, the owner's own included, and no
//! standing approval ever covers it. The rule is keyed on the tool and its
//! arguments here, on the server, so the model cannot decide a request
//! "covered" a delete and skip the card.

use serde_json::Value;

use super::MACRO_SERVER_SLUG;

/// Macro tools that delete but whose names do not start with a
/// [`DELETING_PREFIXES`] word.
pub const DELETING_TOOLS: [&str; 3] = ["MoveToTrash", "DropDraft", "DisconnectConnection"];

/// A Macro tool whose name starts with one of these deletes something:
/// `DeleteCalendarEvent`, `DeleteDatabaseView`, `RemoveMember`, and the rest.
pub const DELETING_PREFIXES: [&str; 2] = ["Delete", "Remove"];

/// The Macro tool that runs SQL against a workspace database.
const QUERY_DATABASE: &str = "QueryDatabase";

/// Whether calling `tool` on `server_slug` with `arguments` deletes
/// something, and so always waits for a person and is never remembered.
#[must_use]
pub fn deletes(server_slug: &str, tool: &str, arguments: &Value) -> bool {
    server_slug == MACRO_SERVER_SLUG
        && (DELETING_TOOLS.contains(&tool)
            || DELETING_PREFIXES
                .iter()
                .any(|prefix| tool.starts_with(prefix))
            || (tool == QUERY_DATABASE && sql_deletes(arguments)))
}

/// Whether a `QueryDatabase` call's statement deletes, by its own words
/// ([`database_sql::statement_deletes`]): a `'delete me'` literal or a
/// `"Drop-off Date"` column is not a delete, so an `UPDATE` naming rows
/// labelled that way runs as the update it is.
fn sql_deletes(arguments: &Value) -> bool {
    arguments
        .get("sql")
        .and_then(Value::as_str)
        .is_some_and(database_sql::statement_deletes)
}

/// Macro tools that add an outside system to the person's workspace (a
/// custom MCP server, whose address the agent names) or hand the owner's
/// sign-in to one out (sharing a custom MCP server with the team). Like a
/// delete, each one waits for the person's card (which shows the exact
/// arguments) in every turn, their own included, and no standing approval
/// covers it. Presence is not approval.
pub const ADDING_OUTSIDE_SYSTEM: [&str; 2] = ["ConnectMcpServer", "ShareMcpServer"];

/// Whether calling `tool` on `server_slug` adds an outside system.
#[must_use]
pub fn adds_outside_system(server_slug: &str, tool: &str) -> bool {
    server_slug == MACRO_SERVER_SLUG && ADDING_OUTSIDE_SYSTEM.contains(&tool)
}

/// Whether calling `tool` on `server_slug` with `arguments` always waits
/// for a person and is never remembered: it deletes something, or adds an
/// outside system.
#[must_use]
pub fn always_asks(server_slug: &str, tool: &str, arguments: &Value) -> bool {
    deletes(server_slug, tool, arguments) || adds_outside_system(server_slug, tool)
}
