use serde_json::json;

use super::*;
use crate::domain::operations;

fn rule(key: &str) -> Option<DeleteRule> {
    let operation = operations()
        .get(key)
        .unwrap_or_else(|| panic!("{key} is an SDK operation"));
    delete_rule(key, operation)
}

#[test]
fn every_named_operation_is_in_the_catalog() {
    for key in KEEPING.iter().chain(DELETING.iter()) {
        assert!(operations().contains_key(*key), "{key}");
    }
    assert!(operations().contains_key(QUERY_DATABASES));
    assert!(operations().contains_key(APPLY_DATABASE_OPS));
}

#[test]
fn deletes_and_trash_always_ask() {
    for key in [
        "storage.deleteDocument",
        "storage.permanentlyDeleteDocument",
        "storage.deleteProjectHandler",
        "storage.deleteDashboard",
        "storage.deleteApp",
        "storage.deleteChannel",
        "storage.deleteBot",
        "storage.deleteCallRecord",
        "storage.deleteInitiative",
        "storage.trashCrmPipeline",
        "storage.removeCrmPipelineEntries",
        "calendar.deleteCalendarEvent",
        "email.deleteDraft",
        "auth.removeUserFromTeam",
        "cognition.deletePipedreamMcpConnection",
        "scheduled-action.deleteScheduledAction",
        "properties.deletePropertyOption",
    ] {
        assert_eq!(rule(key), Some(DeleteRule::Always), "{key}");
    }
}

#[test]
fn reads_writes_and_housekeeping_never_ask() {
    for key in [
        "storage.getDocument",
        "storage.createDatabase",
        "storage.updateApp",
        "storage.removePinHandler",
        "storage.removeFavoriteByEntity",
        "auth.cancelCodexLogin",
    ] {
        assert_eq!(rule(key), None, "{key}");
    }
}

#[test]
fn a_query_asks_only_when_its_sql_deletes() {
    assert_eq!(rule(QUERY_DATABASES), Some(DeleteRule::Sql));
    let sql = |sql: &str| json!({ "sql": sql });
    for deleting in ["DELETE FROM leads", "drop table leads", "TRUNCATE leads"] {
        assert!(
            deletes_request(DeleteRule::Sql, Some(&sql(deleting))),
            "{deleting}"
        );
    }
    for keeping in [
        "SELECT * FROM leads",
        "UPDATE leads SET name = 'x'",
        "UPDATE leads SET name = 'x' WHERE name = 'TEST delete me'",
    ] {
        assert!(
            !deletes_request(DeleteRule::Sql, Some(&sql(keeping))),
            "{keeping}"
        );
    }
    assert!(
        deletes_request(DeleteRule::Sql, None),
        "an unread body asks"
    );
}

#[test]
fn database_ops_ask_only_when_one_deletes() {
    assert_eq!(rule(APPLY_DATABASE_OPS), Some(DeleteRule::DatabaseOps));
    let ops = |kind: &str| {
        json!({ "ops": [
            { "kind": "rows", "table": "t", "change": { "kind": "insert", "rows": [] } },
            { "kind": "rows", "table": "t", "change": { "kind": kind } },
        ] })
    };
    assert!(deletes_request(
        DeleteRule::DatabaseOps,
        Some(&ops("delete"))
    ));
    assert!(deletes_request(
        DeleteRule::DatabaseOps,
        Some(&ops("delete_option"))
    ));
    assert!(!deletes_request(
        DeleteRule::DatabaseOps,
        Some(&ops("update"))
    ));
    assert!(deletes_request(DeleteRule::DatabaseOps, Some(&json!({}))));
}

/// Finding pipeline entries is a POST that only reads: a run's call log
/// and its dry run treat it as a read.
#[test]
fn finding_pipeline_entries_is_a_read() {
    let find = &crate::domain::operations()["storage.findCrmPipelineEntries"];
    assert_eq!(find.method, "POST");
    assert!(!find.write);
    assert!(crate::domain::operations()["storage.updateCrmPipelineEntries"].write);
}
