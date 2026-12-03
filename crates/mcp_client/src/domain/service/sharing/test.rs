use macro_user_id::cowlike::CowLike;
use serde_json::json;

use super::*;

fn tool(annotations: serde_json::Value) -> rmcp::model::Tool {
    let mut tool = json!({"name": "t", "description": "d", "inputSchema": {"type": "object"}});
    if !annotations.is_null() {
        tool["annotations"] = annotations;
    }
    serde_json::from_value(tool).expect("a tool")
}

fn user(id: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(id).unwrap().into_owned()
}

#[test]
fn only_a_tool_the_server_marks_read_only_and_not_destructive_counts_as_a_read() {
    assert!(marked_read_only(&tool(json!({"readOnlyHint": true}))));
    assert!(marked_read_only(&tool(
        json!({"readOnlyHint": true, "destructiveHint": false})
    )));
    // No annotation, an empty one, a write, and a contradiction are writes.
    assert!(!marked_read_only(&tool(serde_json::Value::Null)));
    assert!(!marked_read_only(&tool(json!({}))));
    assert!(!marked_read_only(&tool(json!({"title": "Looks harmless"}))));
    assert!(!marked_read_only(&tool(json!({"readOnlyHint": false}))));
    assert!(!marked_read_only(&tool(
        json!({"readOnlyHint": true, "destructiveHint": true})
    )));
}

/// Security review (HIGH): the key a grantee sees is the grant's random id, so
/// nothing in it is derived from the server's URL or its owner and it
/// cannot be used to test guesses of a secret URL offline.
#[test]
fn a_shared_key_is_the_grants_random_id_and_derives_nothing_from_the_url() {
    let share = Uuid::now_v7();
    let key = SharedServerKey::for_share(share);
    assert_eq!(key.as_str().len(), 32);
    assert_eq!(key.as_str(), share.simple().to_string());
    assert_eq!(SharedServerKey::parse(key.as_str()), Some(key.clone()));
    // The same server and owner, shared again, gets another key.
    assert_ne!(key, SharedServerKey::for_share(Uuid::now_v7()));
    let shared = SharedServer {
        share_id: share,
        server: McpServerRecord {
            user_id: user("macro|owner@example.com"),
            url: "https://mcp.example.com/mcp?key=abc".into(),
            server_name: "Notes".into(),
            credentials: None,
            enabled: true,
        },
        mode: ShareMode::ReadOnly,
        hidden: false,
    };
    assert_eq!(shared.key(), key, "the key is the grant's, not the URL's");
    for bad in ["", "abc", &key.as_str().to_uppercase(), &format!("{key}0")] {
        assert_eq!(SharedServerKey::parse(bad), None, "{bad}");
    }
}

#[test]
fn a_shared_servers_namespace_says_it_is_shared_and_whose() {
    let shared = |owner: &str| SharedServer {
        share_id: Uuid::now_v7(),
        server: McpServerRecord {
            user_id: user(owner),
            url: "https://mcp.example.com/mcp".into(),
            server_name: "Notes".into(),
            credentials: None,
            enabled: true,
        },
        mode: ShareMode::ReadOnly,
        hidden: false,
    };
    let one = shared("macro|owner@example.com").namespace();
    let other = shared("macro|other@example.com").namespace();
    assert!(one.starts_with("shared_Notes_"), "{one}");
    assert_ne!(one, other, "two teammates' servers of one name stay apart");
    assert_ne!(one, "Notes");
}

#[test]
fn a_recorded_tool_name_fits_the_use_log() {
    assert_eq!(recorded_tool("read_notes"), "read_notes");
    assert_eq!(recorded_tool(""), "tool");
    assert_eq!(recorded_tool(&"x".repeat(500)).chars().count(), 200);
}

#[test]
fn refusals_say_what_happened_in_plain_words() {
    assert_eq!(
        UseRefusal::ReadOnly("write_note".into()).to_string(),
        "this server is shared with you to view only, and write_note may make changes"
    );
    assert_eq!(
        UseRefusal::Limit.to_string(),
        "This shared server has reached its limit for now."
    );
    assert!(!UseRefusal::Unattended.to_string().contains('\u{2014}'));
}
