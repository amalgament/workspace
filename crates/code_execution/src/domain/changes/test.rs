use serde_json::json;

use super::*;
use crate::domain::operations;

fn asks(key: &str) -> bool {
    let operation = operations()
        .get(key)
        .unwrap_or_else(|| panic!("{key} is an SDK operation"));
    asks_first(key, operation)
}

#[test]
fn creating_or_changing_a_routine_asks_first() {
    assert!(asks("scheduled-action.createScheduledAction"));
    assert!(asks("scheduled-action.updateScheduledAction"));
}

#[test]
fn reads_never_ask_first() {
    assert!(!asks("scheduled-action.listScheduledActions"));
    assert!(!asks("scheduled-action.getScheduledAction"));
}

#[test]
fn every_operation_that_saves_nothing_is_in_the_catalog_and_never_asks() {
    for key in SAVES_NOTHING {
        assert!(operations().contains_key(key), "{key}");
        assert!(!asks(key), "{key}");
    }
}

#[test]
fn code_modes_own_routes_never_ask_first() {
    for path in [
        "/agent-sessions/{session_id}/views",
        "/agent-sessions/{session_id}/ui-commands",
        "/agent-sessions/{session_id}/reviews",
        "/agent-sessions/{session_id}/reviews/{review_id}",
        "/agent-sessions/{session_id}/code-executions/{execution_id}/connected-apps/{kind}/{key}/calls",
    ] {
        let operation = Operation {
            label: "Code mode".into(),
            method: "POST".into(),
            path: path.into(),
            write: true,
        };
        assert!(!asks_first("agent-harness.someRoute", &operation), "{path}");
    }
    let session_write = Operation {
        label: "Rename".into(),
        method: "PATCH".into(),
        path: "/agent-sessions/{session_id}".into(),
        write: true,
    };
    assert!(asks_first("agent-harness.renameAgentSession", &session_write));
}

#[test]
fn sql_that_only_reads_changes_nothing_and_any_other_sql_changes() {
    for sql in ["SELECT * FROM leads", "with x as (select 1) select * from x"] {
        assert!(
            !changes_request(QUERY_DATABASES, Some(&json!({ "sql": sql }))),
            "{sql}"
        );
    }
    for sql in [
        "CREATE TABLE zq (id int)",
        "INSERT INTO zq VALUES (1), (2)",
        "UPDATE zq SET id = 3",
        "SELECT * INTO copy FROM zq",
        "SELECT 1; INSERT INTO zq VALUES (4)",
    ] {
        assert!(
            changes_request(QUERY_DATABASES, Some(&json!({ "sql": sql }))),
            "{sql}"
        );
    }
    assert!(changes_request(QUERY_DATABASES, None), "unreadable SQL asks");
    assert!(changes_request(
        "scheduled-action.createScheduledAction",
        None
    ));
}
