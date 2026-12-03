use super::*;
use serde_json::json;

fn text(result: &CallToolResult) -> String {
    result.content[0]
        .as_text()
        .expect("the first block is text")
        .text
        .clone()
}

/// Every shape a tool can return: an object keeps its structured content,
/// anything else is sent as text only, which is what the spec allows.
#[test]
fn structured_content_is_an_object_or_absent() {
    for value in [
        json!({"id": 1}),
        json!([{"id": 1}, {"id": 2}]),
        json!([]),
        json!("text"),
        json!(3),
        json!(true),
        Value::Null,
    ] {
        let result = structured(value.clone());
        assert!(
            result
                .structured_content
                .as_ref()
                .is_none_or(Value::is_object),
            "{value} gave structured content that is not an object"
        );
        assert_eq!(text(&result), value.to_string(), "the text block changed");
        assert_eq!(result.is_error, Some(false));
        let wire = serde_json::to_value(&result).expect("a result serializes");
        assert!(
            wire.get("structuredContent").is_none_or(Value::is_object),
            "{wire}"
        );
    }
}

#[test]
fn an_object_keeps_its_structured_content() {
    let value = json!({"projects": [{"id": 1}]});
    assert_eq!(structured(value.clone()).structured_content, Some(value));
}

#[test]
fn a_list_is_sent_as_text_only() {
    let value = json!([{"id": "p1", "name": "Intake"}]);
    let result = structured(value.clone());
    assert_eq!(result.structured_content, None);
    let parsed: Value = serde_json::from_str(&text(&result)).expect("the text is JSON");
    assert_eq!(parsed, value);
}
