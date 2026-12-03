use super::*;
use serde_json::json;
#[path = "../../../../import_tracker/test_support.rs"]
mod support;

async fn client(proxy: Arc<support::Proxy>) -> Client<support::Proxy> {
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let connections = Connections::new(
        Arc::new(support::Store),
        Some(proxy),
        "trello",
        Duration::ZERO,
    );
    Client(connections.open(&user).await.unwrap())
}

#[tokio::test(start_paused = true)]
async fn reads_boards_cards_checklists_and_comments() {
    let proxy = Arc::new(support::Proxy::new(vec![
        json!([{"id": "b1", "name": "Roadmap", "desc": "Q1", "url": "https://trello.com/b/b1", "closed": false}]),
        json!([{"id": "l1", "name": "Doing", "closed": false}, {"id": "l2", "name": "Done", "closed": false}]),
        json!([{"id": "m1", "fullName": "Ann", "username": "ann"}]),
        json!([
            {"id": "a2", "date": "2026-01-02T00:00:00Z", "data": {"text": "second", "card": {"id": "c1"}}, "memberCreator": {"fullName": "Ann"}},
            {"id": "a1", "date": "2026-01-01T00:00:00Z", "data": {"text": "first", "card": {"id": "c1"}}, "memberCreator": {"fullName": "Bo"}}
        ]),
        json!([
            {"id": "c1", "name": "Write copy", "desc": "Draft", "closed": false, "idList": "l1", "idMembers": ["m1"],
             "labels": [{"name": "Marketing", "color": "green"}, {"name": "", "color": "red"}],
             "due": "2026-02-03T12:00:00.000Z", "dueComplete": false, "url": "https://trello.com/c/abc", "idShort": 7,
             "checklists": [{"name": "Steps", "checkItems": [{"name": "Outline", "state": "complete"}, {"name": "Edit", "state": "incomplete"}]}]},
            {"id": "c2", "name": "Archived", "closed": true, "idList": "l1", "dueComplete": true},
            {"id": "bad id", "name": "Broken"}
        ]),
    ]));
    let client = client(proxy.clone()).await;
    let inventory = client.inventory(&|_, _| {}).await.unwrap();

    assert_eq!(inventory.groups.len(), 1);
    assert_eq!(inventory.users.len(), 1);
    assert_eq!(inventory.users[0].email, None);
    assert_eq!(inventory.warnings.len(), 1);
    assert_eq!(inventory.issues.len(), 2);
    let card = &inventory.issues[0];
    assert_eq!(card.identifier, "#7");
    assert_eq!(card.status, "Doing");
    assert_eq!(card.status_category, "started");
    assert_eq!(card.labels, ["Marketing", "red"]);
    assert_eq!(card.due_date.as_deref(), Some("2026-02-03"));
    assert_eq!(card.group.as_ref().unwrap().as_str(), "b1");
    assert!(card.description.contains("- [x] Outline"));
    assert!(card.description.contains("- [ ] Edit"));
    assert!(card.description.contains("Members: Ann"));
    let bodies: Vec<_> = card.comments.iter().map(|c| c.body.as_str()).collect();
    assert_eq!(bodies, ["first", "second"]);
    let archived = &inventory.issues[1];
    assert_eq!(archived.status, "Doing (archived)");
    assert_eq!(archived.status_category, "completed");
    assert!(
        proxy
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|(method, url, body)| method == Method::GET
                && body.is_none()
                && url.starts_with("https://api.trello.com/1/"))
    );
}

#[tokio::test(start_paused = true)]
async fn full_pages_continue_before_the_oldest_id() {
    let first: Vec<Value> = (1..=PAGE)
        .map(|i| json!({"id": format!("{i:024x}"), "name": "Card"}))
        .collect();
    let proxy = Arc::new(support::Proxy::new(vec![
        Value::Array(first),
        json!([{"id": "0000000000000000000000ff", "name": "Older"}]),
    ]));
    let client = client(proxy.clone()).await;
    let board = ObjectId::parse("b1").unwrap();
    let cards = client
        .paged(|before| TrelloRead::Cards {
            board: board.clone(),
            before,
        })
        .await
        .unwrap();
    assert_eq!(cards.len(), PAGE + 1);
    assert!(
        proxy.requests.lock().unwrap()[1]
            .1
            .ends_with(&format!("&before={:024x}", 1))
    );
}
