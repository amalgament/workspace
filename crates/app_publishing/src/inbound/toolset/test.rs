use super::*;
use crate::domain::visitor_reach::{GapUse, UnavailableCall};

#[test]
fn a_tool_request_is_always_public_and_keeps_what_the_model_asked_for_once() {
    let tool = PublishApp {
        app_id: Uuid::nil(),
        queries: vec!["open".to_owned(), "open".to_owned()],
        inserts: vec![ToolInsert {
            database_id: Uuid::nil(),
            table_id: Uuid::nil(),
            columns: vec!["c".to_owned()],
        }],
        home: false,
        indexed: None,
    };
    let request = tool.request();
    assert_eq!(request.audience, Audience::Public);
    assert!(request.invites.is_empty());
    assert_eq!(request.queries, BTreeSet::from(["open".to_owned()]));
    assert_eq!(request.inserts.len(), 1);
}

#[test]
fn asking_the_tool_for_an_invite_audience_is_refused() {
    let invite = serde_json::json!({
        "appId": Uuid::nil(),
        "audience": "invite",
        "invites": ["a@example.com"],
    });
    assert!(serde_json::from_value::<PublishApp>(invite).is_err());
    let public = serde_json::json!({ "appId": Uuid::nil(), "queries": ["open"] });
    assert!(serde_json::from_value::<PublishApp>(public).is_ok());
}

#[test]
fn an_unpublished_app_reads_as_not_published() {
    let tool = ToolPublication::from(None);
    assert!(!tool.published);
    assert_eq!(tool.url, None);
}

#[test]
fn the_tool_tells_the_owner_what_visitors_miss_and_how_to_give_it() {
    let gaps = VisitorGaps {
        calls: vec![UnavailableCall::ReadRows],
        queries_not_chosen: vec!["openings".to_owned()],
        actions_not_available: Vec::new(),
        uses: vec![
            GapUse {
                call: "workspace.readRows".to_owned(),
                sites: vec!["function loadEntries".to_owned()],
            },
            GapUse {
                call: "workspace.runQuery('openings')".to_owned(),
                sites: Vec::new(),
            },
        ],
    };
    assert_eq!(
        cannot_use(&gaps),
        vec!["workspace.readRows, in function loadEntries".to_owned()]
    );
    let note = visitor_note(&gaps).expect("a note");
    assert!(note.contains("workspace.readRows, in function loadEntries"), "{note}");
    assert!(note.contains("named query"), "{note}");
    assert!(note.contains("openings"), "{note}");
    assert_eq!(visitor_note(&VisitorGaps::default()), None);
}

#[test]
fn a_version_someone_else_changed_is_named_or_read_as_a_teammate() {
    assert_eq!(
        changed_by_line(&VersionAuthor {
            version: 2,
            name: Some("Ada Lovelace".to_owned()),
        }),
        "Version 2 was changed by Ada Lovelace."
    );
    assert_eq!(
        changed_by_line(&VersionAuthor {
            version: 3,
            name: None,
        }),
        "Version 3 was changed by a teammate."
    );
}
