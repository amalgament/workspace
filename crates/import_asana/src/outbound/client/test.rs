use super::*;
use serde_json::json;
#[path = "../../../../import_tracker/test_support.rs"]
mod support;

fn task(gid: &str, extra: Value) -> Value {
    let mut task = json!({"gid": gid, "name": format!("Task {gid}"), "permalink_url": format!("https://app.asana.com/0/p1/{gid}")});
    for (key, value) in extra.as_object().unwrap() {
        task[key] = value.clone();
    }
    task
}

fn page(data: Value) -> Value {
    json!({"data": data, "next_page": null})
}

#[tokio::test(start_paused = true)]
async fn reads_projects_tasks_subtasks_and_comments() {
    let proxy = Arc::new(support::Proxy::new(vec![
        page(json!([{"gid": "1", "name": "Acme"}])),
        json!({"data": [{"gid": "u1", "name": "Ann", "email": "ann@example.com"}], "next_page": {"offset": "o+1"}}),
        page(json!([])),
        page(
            json!([{"gid": "p1", "name": "Launch", "notes": "Plan", "permalink_url": "https://app.asana.com/0/p1"}]),
        ),
        page(json!([
            task("t1", json!({
                "notes": "Ship it",
                "num_subtasks": 1,
                "assignee": {"email": "ann@example.com"},
                "due_on": "2026-01-02",
                "tags": [{"name": "urgent"}],
                "memberships": [{"project": {"gid": "p1"}, "section": {"name": "In Progress"}}],
                "custom_fields": [{"name": "Priority", "display_value": "High"}, {"name": "Effort", "display_value": "3"}]
            })),
            task("t2", json!({"completed": true, "memberships": [{"project": {"gid": "p1"}, "section": {"name": "In Progress"}}]})),
            {"gid": "bad/id", "name": "Broken"}
        ])),
        page(json!([task("t3", json!({})), task("t1", json!({}))])),
        page(json!([task("t1a", json!({"parent": {"gid": "t1"}}))])),
        page(json!([
            {"gid": "s1", "type": "comment", "text": "Looks good", "created_at": "2026-01-01T00:00:00Z", "created_by": {"name": "Ann"}},
            {"gid": "s2", "type": "system", "text": "changed the due date"}
        ])),
        page(json!([])),
        page(json!([])),
        page(json!([])),
    ]));
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let connections = Connections::new(
        Arc::new(support::Store),
        Some(proxy.clone()),
        "asana",
        Duration::ZERO,
    );
    let client = Client(connections.open(&user).await.unwrap());
    let inventory = client.inventory(&|_, _| {}).await.unwrap();

    assert_eq!(inventory.groups.len(), 1);
    assert_eq!(inventory.groups[0].description.as_deref(), Some("Plan"));
    assert_eq!(inventory.users.len(), 1);
    assert_eq!(inventory.warnings.len(), 1, "{:?}", inventory.warnings);
    let ids: Vec<_> = inventory.issues.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["t1", "t2", "t3", "t1a"]);
    let t1 = &inventory.issues[0];
    assert_eq!(t1.status, "In Progress");
    assert_eq!(t1.status_category, "started");
    assert_eq!(t1.priority.as_deref(), Some("High"));
    assert_eq!(t1.labels, ["urgent"]);
    assert_eq!(t1.assignee_email.as_deref(), Some("ann@example.com"));
    assert_eq!(t1.due_date.as_deref(), Some("2026-01-02"));
    assert_eq!(t1.group.as_ref().unwrap().as_str(), "p1");
    assert!(t1.description.contains("Effort: 3"));
    assert_eq!(t1.comments.len(), 1);
    assert_eq!(t1.comments[0].author, "Ann");
    assert_eq!(inventory.issues[1].status_category, "completed");
    assert!(inventory.issues[2].group.is_none());
    let sub = &inventory.issues[3];
    assert_eq!(sub.parent.as_ref().unwrap().as_str(), "t1");
    assert_eq!(sub.group.as_ref().unwrap().as_str(), "p1");

    let requests = proxy.requests.lock().unwrap();
    assert!(
        requests
            .iter()
            .all(|(method, _, body)| method == Method::GET && body.is_none())
    );
    assert!(requests[2].1.ends_with("&limit=100&offset=o%2B1"));
    assert!(
        requests[6]
            .1
            .starts_with("https://app.asana.com/api/1.0/tasks/t1/subtasks?")
    );
}

#[tokio::test(start_paused = true)]
async fn a_repeated_offset_fails_instead_of_truncating() {
    let proxy = Arc::new(support::Proxy::new(vec![
        json!({"data": [], "next_page": {"offset": "same"}}),
        json!({"data": [], "next_page": {"offset": "same"}}),
    ]));
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let connections = Connections::new(
        Arc::new(support::Store),
        Some(proxy),
        "asana",
        Duration::ZERO,
    );
    let client = Client(connections.open(&user).await.unwrap());
    assert!(matches!(
        client.all(AsanaRead::Workspaces).await,
        Err(TrackerError::Decode(_))
    ));
}
