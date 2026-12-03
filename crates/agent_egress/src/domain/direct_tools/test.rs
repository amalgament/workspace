use super::*;
use serde_json::{Value, json};

fn tool(name: &str, description: &str) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {"type": "object", "properties": {"q": {"type": "string"}}},
    })
}

fn catalog() -> Vec<Value> {
    vec![
        tool("CreateApp", "Create an app people open in the workspace. Long contract follows."),
        tool("ListCompanies", "List the CRM companies in the workspace."),
        tool("CreateDocument", "Create a markdown document."),
        tool("QueryDatabase", "Run SQL on a database: CREATE DATABASE, INSERT, UPDATE, SELECT."),
        tool("SendChannelMessage", "Send a message to a channel."),
    ]
}

fn result_names(text: &str) -> Vec<&str> {
    text.lines()
        .filter_map(|line| line.strip_prefix("- "))
        .filter_map(|line| line.split(':').next())
        .collect()
}

#[test]
fn a_search_ranks_name_matches_first() {
    let found = search(&catalog(), "create an app", None);
    assert_eq!(result_names(&found)[0], "CreateApp");
    assert!(found.contains("Call DescribeTool"));
}

#[test]
fn a_search_matches_plurals_and_descriptions() {
    let found = search(&catalog(), "CRM companies", None);
    assert_eq!(result_names(&found), ["ListCompanies"]);
    let found = search(&catalog(), "databases", None);
    assert_eq!(result_names(&found), ["QueryDatabase"]);
}

#[test]
fn a_search_keeps_to_its_limit_and_the_most() {
    let found = search(&catalog(), "create", Some(1));
    assert_eq!(result_names(&found).len(), 1);
    let found = search(&catalog(), "workspace create", Some(500));
    assert!(result_names(&found).len() <= MAX_RESULTS);
}

#[test]
fn a_search_with_no_match_says_so() {
    let found = search(&catalog(), "teleport", None);
    assert!(found.starts_with("No workspace tool matched"));
}

#[test]
fn a_search_never_returns_a_meta_tool() {
    let mut listed = catalog();
    listed.extend(meta_tool_definitions());
    let found = search(&listed, "search tools describe call", Some(20));
    for meta in META_TOOLS {
        assert!(!result_names(&found).contains(&meta), "{meta} was returned");
    }
}

#[test]
fn a_summary_is_the_first_sentence() {
    let found = search(&catalog(), "app", None);
    assert!(found.contains("- CreateApp: Create an app people open in the workspace."));
    assert!(!found.contains("Long contract"));
}

#[test]
fn describe_gives_the_full_schema() {
    let text = describe(&catalog(), "QueryDatabase").expect("described");
    let described: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(described["name"], "QueryDatabase");
    assert_eq!(described["inputSchema"]["properties"]["q"]["type"], "string");
    assert!(describe(&catalog(), "Nope").is_none());
    assert!(describe(&meta_tool_definitions(), CALL_TOOL).is_none());
}

#[test]
fn call_tool_unwraps_the_named_tool() {
    let call = unwrap_call(&json!({"name": "ListCompanies", "arguments": {"limit": 5}}))
        .expect("unwrapped");
    assert_eq!(call.name, "ListCompanies");
    assert_eq!(call.arguments, json!({"limit": 5}));
}

#[test]
fn call_tool_accepts_missing_or_string_arguments() {
    let call = unwrap_call(&json!({"name": "SelfKnowledge"})).expect("unwrapped");
    assert_eq!(call.arguments, json!({}));
    let call = unwrap_call(&json!({"name": "ListCompanies", "arguments": "{\"limit\": 2}"}))
        .expect("unwrapped");
    assert_eq!(call.arguments, json!({"limit": 2}));
}

#[test]
fn call_tool_refuses_no_name_a_meta_tool_and_bad_arguments() {
    assert!(unwrap_call(&json!({"arguments": {}})).is_err());
    assert!(unwrap_call(&json!({"name": CALL_TOOL, "arguments": {}})).is_err());
    assert!(unwrap_call(&json!({"name": "ListCompanies", "arguments": [1]})).is_err());
    assert!(unwrap_call(&json!({"name": "ListCompanies", "arguments": "nope"})).is_err());
}

#[test]
fn the_meta_tools_are_named_and_shaped() {
    let definitions = meta_tool_definitions();
    let names: Vec<&str> = definitions
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, META_TOOLS);
    for definition in &definitions {
        assert_eq!(definition["inputSchema"]["type"], "object");
    }
}

#[test]
fn an_example_call_comes_from_the_description_or_the_schema() {
    let documented = json!({
        "name": "CreateRoutine",
        "description": "Make one.\n\n```json\n{\"configuration\":{\"name\":\"Weekly\"}}\n```\nMore.",
        "inputSchema": {"type": "object"},
    });
    assert_eq!(example_call(&documented), json!({"configuration": {"name": "Weekly"}}));
    let schema_only = json!({
        "name": "ListCompanies",
        "description": "List them.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "q": {"type": "string"},
                "limit": {"type": "integer"},
                "acting_as": {"type": "string", "enum": ["requester", "owner"]},
            },
            "required": ["q", "acting_as"],
        },
    });
    assert_eq!(
        example_call(&schema_only),
        json!({"q": "...", "acting_as": "requester"})
    );
    let described: Value =
        serde_json::from_str(&describe(&[schema_only], "ListCompanies").unwrap()).unwrap();
    assert_eq!(described["exampleCall"]["name"], "ListCompanies");
}
