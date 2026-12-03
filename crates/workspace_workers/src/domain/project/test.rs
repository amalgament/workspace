use serde_json::json;
use uuid::Uuid;

use super::strict_manifest;
use crate::domain::models::WorkerError;

fn reason(manifest: serde_json::Value) -> String {
    match strict_manifest(manifest) {
        Err(WorkerError::Invalid(reason)) => reason,
        other => panic!("expected a refusal: {other:?}"),
    }
}

#[test]
fn a_project_manifest_reads_like_a_worker_manifest() {
    let database = Uuid::now_v7();
    let table = Uuid::now_v7();
    let manifest = strict_manifest(json!({
        "reads": [{"databaseId": database, "tableIds": [table]}],
        "writes": [{"databaseId": database, "tableIds": [table], "name": "Intake"}],
        "connections": [{"app": "gmail", "actions": ["GMAIL_FETCH_EMAILS"]}],
    }))
    .unwrap();
    assert_eq!(manifest.reads[0].database_id, database);
    assert_eq!(manifest.writes[0].table_ids, vec![table]);
    assert!(manifest.allows_connection("gmail", "GMAIL_FETCH_EMAILS"));
    assert_eq!(strict_manifest(json!({})).unwrap(), Default::default());
}

#[test]
fn an_unknown_manifest_field_is_refused_at_every_level() {
    let database = Uuid::now_v7();
    for manifest in [
        json!({"secrets": ["API_KEY"]}),
        json!({"reads": [{"databaseId": database, "tableIds": [], "allTables": true}]}),
        json!({"connections": [{"app": "gmail", "actions": [], "scopes": ["all"]}]}),
        json!({"Reads": []}),
    ] {
        let found = reason(manifest.clone());
        assert!(found.contains("unknown field"), "{manifest}: {found}");
        assert!(found.contains("amalgament.json"), "{found}");
    }
    assert!(reason(json!([])).contains("not valid"));
    assert!(
        reason(json!({"reads": [{"databaseId": "nope", "tableIds": []}]})).contains("not valid")
    );
}

#[test]
fn custom_connections_and_operations_are_carried_and_are_rights() {
    let connection = Uuid::now_v7();
    let manifest = strict_manifest(json!({
        "customConnections": [connection],
        "customOperations": [{"connection": connection, "method": "POST", "path": "/v1/loans"}],
    }))
    .unwrap();
    assert_eq!(manifest.custom_connections, vec![connection]);
    assert_eq!(manifest.custom_operations[0].path, "/v1/loans");
    // They are part of what a consent and an approval cover.
    assert_ne!(
        manifest.rights(),
        strict_manifest(json!({})).unwrap().rights()
    );
    assert_ne!(
        manifest.rights(),
        strict_manifest(json!({"customConnections": [connection]}))
            .unwrap()
            .rights()
    );
    for bad in [
        json!({"customOperations": [{"connection": connection, "method": "POST", "path": "/x", "anyPath": true}]}),
        json!({"customOperations": [{"connection": connection, "method": "TRACE", "path": "/x"}]}),
        json!({"custom_connections": [connection]}),
    ] {
        assert!(reason(bad.clone()).contains("not valid"), "{bad}");
    }
}
