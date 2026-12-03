use super::*;
use serde_json::{Value, json};
#[path = "../../../../import_tracker/test_support.rs"]
mod support;

#[tokio::test(start_paused = true)]
async fn reads_spaces_folders_lists_tasks_and_comments() {
    let full_comments: Vec<Value> = (0..COMMENT_PAGE)
        .map(|i| json!({"id": format!("{}", 100 - i), "comment_text": format!("c{i}"), "user": {"username": "ann"}, "date": format!("{}", 1_700_000_000_000_u64 - i as u64)}))
        .collect();
    let proxy = Arc::new(support::Proxy::new(vec![
        json!({"teams": [{"id": "9", "name": "Acme", "members": [{"user": {"id": 1, "username": "ann", "email": "ann@example.com"}}]}]}),
        json!({"spaces": [{"id": "s1", "name": "Product"}]}),
        json!({"folders": [{"id": "f1", "name": "Q1", "lists": [{"id": "l1", "name": "Launch", "content": "Goals"}]}]}),
        json!({"lists": [{"id": "l2", "name": "Inbox"}]}),
        json!({"tasks": [
            {"id": "t1", "custom_id": "ENG-1", "name": "Build", "markdown_description": "**Do** it",
             "status": {"status": "in review", "type": "custom"}, "priority": {"priority": "normal"},
             "assignees": [{"email": "ann@example.com"}], "due_date": "1709251200000",
             "tags": [{"name": "backend"}], "parent": null, "url": "https://app.clickup.com/t/t1"},
            {"id": "t2", "name": "Sub", "status": {"status": "complete", "type": "closed"}, "parent": "t1", "priority": null}
        ], "last_page": false}),
        Value::Object(serde_json::Map::from_iter([(
            "comments".to_string(),
            Value::Array(full_comments),
        )])),
        json!({"comments": []}),
        json!({"comments": []}),
        json!({"tasks": [], "last_page": true}),
        json!({"tasks": [{"id": "t1", "name": "Build"}], "last_page": true}),
    ]));
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let connections = Connections::new(
        Arc::new(support::Store),
        Some(proxy.clone()),
        "clickup",
        Duration::ZERO,
    );
    let client = Client(connections.open(&user).await.unwrap());
    let inventory = client.inventory(&|_, _| {}).await.unwrap();

    let titles: Vec<_> = inventory.groups.iter().map(|g| g.title.as_str()).collect();
    assert_eq!(titles, ["Product / Q1 / Launch", "Product / Inbox"]);
    assert_eq!(inventory.users[0].email.as_deref(), Some("ann@example.com"));
    assert_eq!(
        inventory.issues.len(),
        2,
        "the task listed twice is kept once"
    );
    let t1 = &inventory.issues[0];
    assert_eq!(t1.identifier, "ENG-1");
    assert_eq!(t1.status_category, "started");
    assert_eq!(t1.priority.as_deref(), Some("Medium"));
    assert_eq!(t1.due_date.as_deref(), Some("2024-03-01"));
    assert_eq!(t1.assignee_email.as_deref(), Some("ann@example.com"));
    assert_eq!(t1.labels, ["backend"]);
    assert_eq!(t1.comments.len(), COMMENT_PAGE);
    assert_eq!(t1.comments[0].body, format!("c{}", COMMENT_PAGE - 1));
    let t2 = &inventory.issues[1];
    assert_eq!(t2.status_category, "completed");
    assert_eq!(t2.parent.as_ref().unwrap().as_str(), "t1");
    let requests = proxy.requests.lock().unwrap();
    assert!(requests[6].1.ends_with(&format!(
        "/task/t1/comment?start={}&start_id={}",
        1_700_000_000_000_u64 - (COMMENT_PAGE as u64 - 1),
        100 - (COMMENT_PAGE - 1)
    )));
    assert!(requests[8].1.contains("/list/l1/task?page=1&"));
    assert!(
        requests
            .iter()
            .all(|(method, _, body)| method == Method::GET && body.is_none())
    );
}
