use super::*;
use serde_json::json;
#[path = "../../../../import_tracker/test_support.rs"]
mod support;

#[test]
fn every_query_is_a_fixed_read() {
    let reads = [
        MondayRead::Users { page: 1 },
        MondayRead::Boards { page: 1 },
        MondayRead::Items {
            board: ObjectId::parse("1").unwrap(),
        },
        MondayRead::NextItems {
            cursor: "abc".into(),
        },
    ];
    for read in reads {
        let query = read.body()["query"].as_str().unwrap().to_string();
        assert!(query.starts_with("query "));
        assert!(!query.contains("mutation"));
    }
}

#[tokio::test(start_paused = true)]
async fn reads_boards_items_subitems_and_updates() {
    let item = json!({
        "id": "100", "name": "Launch site", "url": "https://acme.monday.com/boards/1/pulses/100", "state": "active",
        "group": {"title": "This week"},
        "column_values": [
            {"id": "status", "type": "status", "text": "Working on it", "value": "{\"index\":0}", "column": {"title": "Status"}},
            {"id": "priority", "type": "status", "text": "High", "value": null, "column": {"title": "Priority"}},
            {"id": "person", "type": "people", "text": "Ann", "value": "{\"personsAndTeams\":[{\"id\":7,\"kind\":\"person\"}]}", "column": {"title": "Owner"}},
            {"id": "date", "type": "date", "text": "2026-05-01", "value": "{\"date\":\"2026-05-01\"}", "column": {"title": "Due"}},
            {"id": "tags", "type": "tags", "text": "web, launch", "value": null, "column": {"title": "Tags"}},
            {"id": "budget", "type": "numbers", "text": "500", "value": "\"500\"", "column": {"title": "Budget"}}
        ],
        "updates": [
            {"id": "u2", "text_body": "Later", "created_at": "2026-01-02T00:00:00Z", "creator": {"name": "Ann"}},
            {"id": "u1", "text_body": "Earlier", "created_at": "2026-01-01T00:00:00Z", "creator": {"name": "Bo"}}
        ],
        "subitems": [{"id": "101", "name": "Copy", "state": "active", "column_values": [
            {"id": "status", "type": "status", "text": "Done", "value": null, "column": {"title": "Status"}}
        ], "updates": []}]
    });
    let proxy = Arc::new(support::Proxy::new(vec![
        json!({"data": {"users": [{"id": 7, "name": "Ann", "email": "ann@example.com"}]}}),
        json!({"data": {"boards": [
            {"id": "1", "name": "Marketing", "description": "Campaigns", "url": "https://acme.monday.com/boards/1", "type": "board"},
            {"id": "2", "name": "Subitems of Marketing", "type": "sub_items_board"}
        ]}}),
        json!({"data": {"boards": [{"items_page": {"cursor": "next1", "items": [item]}}]}}),
        json!({"data": {"next_items_page": {"cursor": null, "items": [{"id": "102", "name": "Plain", "column_values": [], "updates": []}]}}}),
    ]));
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let connections = Connections::new(
        Arc::new(support::Store),
        Some(proxy.clone()),
        "monday",
        Duration::ZERO,
    );
    let client = Client(connections.open(&user).await.unwrap());
    let inventory = client.inventory(&|_, _| {}).await.unwrap();

    assert_eq!(inventory.groups.len(), 1, "subitem boards are not groups");
    let ids: Vec<_> = inventory.issues.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["100", "101", "102"]);
    let launch = &inventory.issues[0];
    assert_eq!(launch.status, "Working on it");
    assert_eq!(launch.status_category, "started");
    assert_eq!(launch.priority.as_deref(), Some("High"));
    assert_eq!(launch.assignee_email.as_deref(), Some("ann@example.com"));
    assert_eq!(launch.due_date.as_deref(), Some("2026-05-01"));
    assert_eq!(launch.labels, ["web", "launch"]);
    assert!(launch.description.contains("Budget: 500"));
    assert!(launch.description.contains("Group: This week"));
    let bodies: Vec<_> = launch.comments.iter().map(|c| c.body.as_str()).collect();
    assert_eq!(bodies, ["Earlier", "Later"]);
    let copy = &inventory.issues[1];
    assert_eq!(copy.parent.as_ref().unwrap().as_str(), "100");
    assert_eq!(copy.status_category, "completed");
    assert_eq!(inventory.issues[2].status_category, "unstarted");
    let requests = proxy.requests.lock().unwrap();
    assert!(
        requests
            .iter()
            .all(|(method, url, _)| method == Method::POST && url == URL)
    );
    assert_eq!(
        requests[3].2.as_ref().unwrap()["variables"]["cursor"],
        "next1"
    );
}

#[tokio::test(start_paused = true)]
async fn graphql_errors_fail_the_read() {
    let proxy = Arc::new(support::Proxy::new(vec![
        json!({"errors": [{"message": "Not authorized"}]}),
    ]));
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let connections = Connections::new(
        Arc::new(support::Store),
        Some(proxy),
        "monday",
        Duration::ZERO,
    );
    let client = Client(connections.open(&user).await.unwrap());
    assert!(matches!(
        client.inventory(&|_, _| {}).await,
        Err(TrackerError::Upstream { status: 200, .. })
    ));
}
