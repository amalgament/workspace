//! Which SDK operations delete, so a session program's delete waits for the
//! owner's card like an agent's delete tool does (owner decision,
//! 2026-11-19: every delete by an AI agent asks first).
//!
//! The bootstrap is handed [`DeleteRule`]s for the operations that may
//! delete and asks the agent harness before sending one
//! (`bootstrap.mjs`, `askFirst`); the harness checks again with
//! [`deletes_request`] and the same `agent_egress` rule the tools use, so
//! the bootstrap's own check only saves a round trip for a plain read.

use serde::Serialize;
use serde_json::Value;

use super::operations::Operation;

/// How an operation that may delete is told to delete.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeleteRule {
    /// Every call deletes or trashes something.
    Always,
    /// A SQL statement (`body.sql`) that deletes rows, columns or tables.
    Sql,
    /// A batch of database ops (`body.ops`), one of which deletes.
    DatabaseOps,
}

/// The SQL route: `storage.queryDatabases`, what `QueryDatabase` runs.
pub const QUERY_DATABASES: &str = "storage.queryDatabases";

/// The database ops route: rows, columns, options, tables and views.
pub const APPLY_DATABASE_OPS: &str = "storage.applyDatabaseOps";

/// Operations sent as `DELETE` that remove nothing a person made: a
/// cancelled sign-in, a pin, a favourite, a seen-position, a mute lifted.
/// Every other `DELETE` asks.
const KEEPING: [&str; 15] = [
    "agent-harness.unregisterAgentSessionWork",
    "auth.cancelCodexLogin",
    "auth.undoCancelTeamComputer",
    "email.cancelBackfillGmail",
    "notification.removeUnsubscribeAll",
    "notification.removeUnsubscribeItem",
    "notification.removeUnsubscribeItems",
    "storage.accessRequestsCancel",
    "storage.cancelChannelAccessRequest",
    "storage.leaveOrEndCall",
    "storage.meetingCancel",
    "storage.meetingCancelPreparation",
    "storage.removeFavoriteByEntity",
    "storage.removePinHandler",
    "storage.deleteUserDocumentViewLocation",
];

/// Operations that delete but are not sent as `DELETE`.
const DELETING: [&str; 3] = [
    "storage.removeCrmPipelineEntries",
    "storage.trashCrmPipeline",
    "storage.whatsappDisconnect",
];

/// Database op change kinds that delete.
const DELETING_OP_KINDS: [&str; 2] = ["delete", "delete_option"];

/// How `key` may delete, or `None` when it never does.
#[must_use]
pub fn delete_rule(key: &str, operation: &Operation) -> Option<DeleteRule> {
    if key == QUERY_DATABASES {
        return Some(DeleteRule::Sql);
    }
    if key == APPLY_DATABASE_OPS {
        return Some(DeleteRule::DatabaseOps);
    }
    if DELETING.contains(&key) || (operation.method == "DELETE" && !KEEPING.contains(&key)) {
        return Some(DeleteRule::Always);
    }
    None
}

/// Whether a request under `rule` with JSON `body` deletes. A body that
/// cannot be read deletes, so a malformed request asks.
#[must_use]
pub fn deletes_request(rule: DeleteRule, body: Option<&Value>) -> bool {
    match rule {
        DeleteRule::Always => true,
        DeleteRule::Sql => body
            .and_then(|body| body.get("sql"))
            .and_then(Value::as_str)
            .is_none_or(database_sql::statement_deletes),
        DeleteRule::DatabaseOps => {
            let Some(ops) = body
                .and_then(|body| body.get("ops"))
                .and_then(Value::as_array)
            else {
                return true;
            };
            ops.iter().any(|op| {
                op.get("change")
                    .and_then(|change| change.get("kind"))
                    .and_then(Value::as_str)
                    .is_some_and(|kind| DELETING_OP_KINDS.contains(&kind))
            })
        }
    }
}

#[cfg(test)]
mod test;
