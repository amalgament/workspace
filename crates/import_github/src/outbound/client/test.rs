use super::*;
use serde_json::json;
#[path = "../../../../import_tracker/test_support.rs"]
mod support;

#[test]
fn repository_names_cannot_steer_the_path() {
    assert!(Repo::parse("octo-org/app.web").is_ok());
    assert!(Repo::parse("octo-org/../admin").is_err());
    assert!(Repo::parse("octo-org/app?x=1").is_err());
    assert!(Repo::parse("noslash").is_err());
}

#[tokio::test(start_paused = true)]
async fn reads_repositories_issues_sub_issues_and_comments() {
    let full_repos: Vec<Value> = (0..PAGE)
        .map(|i| json!({"id": 1000 + i, "full_name": format!("octo/r{i}"), "has_issues": false}))
        .collect();
    let proxy = Arc::new(support::Proxy::new(vec![
        Value::Array(full_repos),
        json!([{"id": 1, "full_name": "octo/app", "html_url": "https://github.com/octo/app", "description": "The app", "has_issues": true}]),
        json!([{"id": 501, "body": "Agreed", "user": {"login": "ann"}, "created_at": "2026-01-01T00:00:00Z", "issue_url": "https://api.github.com/repos/octo/app/issues/1"}]),
        json!([
            {"id": 11, "number": 1, "title": "Crash", "body": "Steps", "state": "open", "labels": [{"name": "bug"}],
             "assignees": [{"login": "ann"}], "milestone": {"title": "v1", "due_on": "2026-03-01T08:00:00Z"},
             "html_url": "https://github.com/octo/app/issues/1", "sub_issues_summary": {"total": 1, "completed": 0}},
            {"id": 12, "number": 2, "title": "Child", "state": "closed", "state_reason": "completed", "html_url": "https://github.com/octo/app/issues/2"},
            {"id": 13, "number": 3, "title": "Dropped", "state": "closed", "state_reason": "not_planned", "html_url": "https://github.com/octo/app/issues/3"},
            {"id": 14, "number": 4, "title": "A PR", "state": "open", "html_url": "https://github.com/octo/app/pull/4", "pull_request": {}}
        ]),
        json!([{"id": 12, "number": 2}]),
    ]));
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let connections = Connections::new(
        Arc::new(support::Store),
        Some(proxy.clone()),
        "github",
        Duration::ZERO,
    );
    let client = Client(connections.open(&user).await.unwrap());
    let inventory = client.inventory(&|_, _| {}).await.unwrap();

    assert_eq!(inventory.groups.len(), 1);
    assert_eq!(inventory.groups[0].title, "octo/app");
    assert_eq!(inventory.issues.len(), 3, "pull requests are not issues");
    let crash = &inventory.issues[0];
    assert_eq!(crash.identifier, "octo/app#1");
    assert_eq!(crash.status_category, "unstarted");
    assert_eq!(crash.labels, ["bug"]);
    assert_eq!(crash.due_date.as_deref(), Some("2026-03-01"));
    assert!(crash.description.contains("Assignees: @ann"));
    assert_eq!(crash.comments.len(), 1);
    assert_eq!(inventory.issues[1].status_category, "completed");
    assert_eq!(inventory.issues[1].parent.as_ref().unwrap().as_str(), "11");
    assert_eq!(inventory.issues[2].status_category, "canceled");
    let requests = proxy.requests.lock().unwrap();
    assert!(requests[1].1.contains("&page=2"));
    assert!(
        requests[4]
            .1
            .starts_with("https://api.github.com/repos/octo/app/issues/1/sub_issues?")
    );
    assert!(
        requests
            .iter()
            .all(|(method, _, body)| method == Method::GET && body.is_none())
    );
}
