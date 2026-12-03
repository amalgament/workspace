use super::*;
use serde_json::json;
#[path = "../../../../import_tracker/test_support.rs"]
mod support;

#[tokio::test(start_paused = true)]
async fn reads_projects_sections_tasks_and_comments() {
    let proxy = Arc::new(support::Proxy::new(vec![
        json!({"results": [
            {"id": "p1", "name": "Home", "is_shared": true, "description": ""},
            {"id": "p2", "name": "Garden", "parent_id": "p1"}
        ], "next_cursor": "c+1"}),
        json!({"results": [], "next_cursor": null}),
        json!({"results": [{"id": "u1", "name": "Ann", "email": "ann@example.com"}], "next_cursor": null}),
        json!({"results": [{"id": "s1", "name": "Doing", "project_id": "p1"}], "next_cursor": null}),
        json!({"results": [
            {"id": "t1", "content": "Paint", "description": "Blue", "project_id": "p1", "section_id": "s1",
             "labels": ["weekend"], "priority": 4, "due": {"date": "2026-04-05"}, "responsible_uid": "u1", "note_count": 1},
            {"id": "t2", "content": "Buy brushes", "project_id": "p1", "parent_id": "t1", "priority": 1, "note_count": 0}
        ], "next_cursor": null}),
        json!({"results": [{"id": "n1", "content": "Use primer", "posted_at": "2026-01-01T00:00:00Z", "posted_uid": "u1"}], "next_cursor": null}),
    ]));
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let connections = Connections::new(
        Arc::new(support::Store),
        Some(proxy.clone()),
        "todoist",
        Duration::ZERO,
    );
    let client = Client(connections.open(&user).await.unwrap());
    let inventory = client.inventory(&|_, _| {}).await.unwrap();

    assert_eq!(inventory.groups.len(), 2);
    assert_eq!(inventory.groups[1].parent.as_ref().unwrap().as_str(), "p1");
    assert_eq!(inventory.warnings, [COMPLETED_WARNING]);
    assert_eq!(inventory.issues.len(), 2);
    let paint = &inventory.issues[0];
    assert_eq!(paint.status, "Doing");
    assert_eq!(paint.status_category, "started");
    assert_eq!(paint.priority.as_deref(), Some("Urgent"));
    assert_eq!(paint.assignee_email.as_deref(), Some("ann@example.com"));
    assert_eq!(paint.due_date.as_deref(), Some("2026-04-05"));
    assert_eq!(paint.comments[0].author, "Ann");
    let brushes = &inventory.issues[1];
    assert_eq!(brushes.parent.as_ref().unwrap().as_str(), "t1");
    assert_eq!(brushes.priority, None);
    assert_eq!(brushes.status_category, "unstarted");
    let requests = proxy.requests.lock().unwrap();
    assert!(requests[1].1.ends_with("/projects?limit=200&cursor=c%2B1"));
    assert_eq!(
        requests.len(),
        6,
        "a task without comments is not asked for them"
    );
}
