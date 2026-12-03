use serde_json::json;

use super::*;

fn tool(slug: &str, schema: Value) -> AppTool {
    AppTool {
        slug: slug.to_owned(),
        description: String::new(),
        input_schema: schema,
        tags: Vec::new(),
    }
}

/// Only listings are picked: a tool whose name changes data never is, and
/// neither is one that needs an argument the import cannot fill.
#[test]
fn picks_only_listings_it_can_call() {
    let tools = vec![
        tool(
            "APP_LIST_CUSTOMERS",
            json!({ "properties": { "limit": {} } }),
        ),
        tool("APP_DELETE_ALL_CUSTOMERS", json!({})),
        tool("APP_LIST_AND_UPDATE_TAGS", json!({})),
        tool("APP_GET_ALL_INVOICES", json!({})),
        tool(
            "APP_LIST_RECORDS",
            json!({ "properties": { "base_id": {} }, "required": ["base_id"] }),
        ),
        tool(
            "APP_LIST_VIEWS",
            json!({ "properties": { "base": { "default": "main" } }, "required": ["base"] }),
        ),
        tool("APP_GET_CUSTOMER", json!({})),
        tool("app_list_lower", json!({})),
    ];
    let picked: Vec<&str> = listing_tools(&tools)
        .iter()
        .map(|tool| tool.slug.as_str())
        .collect();
    assert_eq!(
        picked,
        vec![
            "APP_LIST_VIEWS",
            "APP_LIST_CUSTOMERS",
            "APP_GET_ALL_INVOICES"
        ]
    );
}

/// A tool with Composio's behaviour hints is listed only when it is marked
/// read-only, whatever its name says.
#[test]
fn hinted_tools_must_be_read_only() {
    let tagged = |slug: &str, tags: &[&str]| AppTool {
        tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        ..tool(slug, json!({}))
    };
    let tools = vec![
        tagged("APP_LIST_SAFE", &["readOnlyHint", "idempotentHint"]),
        tagged("APP_LIST_AND_PURGE", &["destructiveHint"]),
        tagged("APP_LIST_OPEN_WORLD", &["openWorldHint"]),
        tagged("APP_LIST_UNTAGGED", &["crm"]),
    ];
    let picked: Vec<&str> = listing_tools(&tools)
        .iter()
        .map(|tool| tool.slug.as_str())
        .collect();
    assert_eq!(picked, vec!["APP_LIST_SAFE", "APP_LIST_UNTAGGED"]);
}

/// The first page fills required defaults and the page size.
#[test]
fn first_arguments_fill_defaults_and_size() {
    let schema = json!({
        "properties": { "base": { "default": "main" }, "page_size": {}, "page": {} },
        "required": ["base"],
    });
    assert_eq!(
        first_arguments(&schema, 20),
        json!({ "base": "main", "page_size": 20, "page": 1 })
    );
}

/// A cursor nested in the answer is found and passed on; the same cursor
/// handed back ends the paging.
#[test]
fn cursor_paging_follows_the_answer() {
    let schema = json!({ "properties": { "limit": {}, "after": {} } });
    let answer = json!({
        "data": { "results": [{ "id": "1" }, { "id": "2" }], "paging": { "next": { "after": "c2" } } }
    });
    let paging = detect_paging(&schema, &answer).unwrap();
    assert_eq!(paging.records_path, vec!["data", "results"]);
    assert_eq!(
        paging.next,
        NextPage::Cursor {
            param: "after".into(),
            path: vec![
                "data".into(),
                "paging".into(),
                "next".into(),
                "after".into()
            ],
        }
    );
    let first = json!({ "limit": 100 });
    let next = next_arguments(&paging, &first, &answer, 2, 100).unwrap();
    assert_eq!(next, json!({ "limit": 100, "after": "c2" }));
    assert_eq!(next_arguments(&paging, &next, &answer, 2, 100), None);
    let last = json!({ "data": { "results": [{ "id": "3" }] } });
    assert_eq!(next_arguments(&paging, &next, &last, 1, 100), None);
}

/// Page numbers advance until a short page.
#[test]
fn page_number_paging_stops_on_a_short_page() {
    let schema = json!({ "properties": { "per_page": {}, "page": {} } });
    let full: Vec<Value> = (0..100).map(|index| json!({ "id": index })).collect();
    let answer = Value::Array(full);
    let paging = detect_paging(&schema, &answer).unwrap();
    assert_eq!(paging.records_path, Vec::<String>::new());
    let next = next_arguments(&paging, &paging.first_page, &answer, 100, 100).unwrap();
    assert_eq!(next["page"], 2);
    assert_eq!(
        next_arguments(&paging, &next, &json!([{ "id": 1 }]), 1, 100),
        None
    );
}

/// An opaque `offset` token is a cursor, not a number to add to.
#[test]
fn an_offset_token_is_a_cursor() {
    let schema = json!({ "properties": { "pageSize": {}, "offset": {} } });
    let answer = json!({ "records": [{ "id": "rec1" }], "offset": "itrX/rec1" });
    let paging = detect_paging(&schema, &answer).unwrap();
    assert_eq!(
        paging.next,
        NextPage::Cursor {
            param: "offset".into(),
            path: vec!["offset".into()],
        }
    );
}

/// The app's total is read wherever it sits near the top.
#[test]
fn finds_totals() {
    assert_eq!(
        find_total(&json!({ "meta": { "total_count": 1234 } })),
        Some(1234)
    );
    assert_eq!(find_total(&json!({ "items": [] })), None);
}
