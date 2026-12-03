use super::DisplayResults;
use crate::{AiHost, tools_for};
use ai_toolset::{ToolSet, schema::generate_validated_input_schema};
use serde_json::{Value, json};

fn assert_local_refs_resolve(root: &Value, node: &Value) {
    match node {
        Value::Object(fields) => {
            if let Some(reference) = fields.get("$ref").and_then(Value::as_str) {
                let pointer = reference.strip_prefix('#').expect("local schema reference");
                assert!(
                    root.pointer(pointer).is_some(),
                    "unresolved reference {reference}"
                );
            }
            for child in fields.values() {
                assert_local_refs_resolve(root, child);
            }
        }
        Value::Array(items) => {
            for child in items {
                assert_local_refs_resolve(root, child);
            }
        }
        _ => {}
    }
}

/// The widget variants a schema's `$defs` lists, by their `type`.
fn widget_types(schema: &Value) -> Vec<String> {
    let widget = &schema["$defs"]["Widget"];
    let variants = widget["anyOf"]
        .as_array()
        .or_else(|| widget["oneOf"].as_array())
        .expect("widget variants");
    variants
        .iter()
        .map(|variant| {
            variant["properties"]["type"]["const"]
                .as_str()
                .expect("a widget type")
                .to_owned()
        })
        .collect()
}

#[test]
fn provider_schema_contains_the_recursive_view_contract_at_the_tool_root() {
    let validated = generate_validated_input_schema::<DisplayResults>().expect("valid schema");
    assert_eq!(validated.name, "DisplayResults");
    assert!(!validated.description.contains("ReadActivity"));
    let schema = serde_json::to_value(validated.schema).expect("serialize schema");
    assert_eq!(schema["required"], json!(["view"]));
    assert_eq!(schema["properties"]["view"]["$ref"], json!("#/$defs/View"));
    assert_eq!(schema["$defs"]["View"]["required"], json!(["widgets"]));
    assert_local_refs_resolve(&schema, &schema);

    assert_eq!(
        widget_types(&schema),
        [
            "md",
            "timeline",
            "list",
            "channelMessage",
            "events",
            "cards",
            "tags",
            "agentUpdates",
            "botCredential",
            "container"
        ]
    );
    let container = schema["$defs"]["Widget"]["anyOf"][9].clone();
    assert_eq!(
        container["properties"]["children"]["items"]["$ref"],
        json!("#/$defs/Widget"),
        "a container's children refer back to the widget"
    );
}

/// Chat sends this schema on every step, so each of the view's types is
/// written once. Inlined at every use it was about 77,000 characters; shared
/// it is about a quarter of that. A view type that grows past this needs a
/// decision, not a quiet rise in what every chat step costs.
const MAX_DISPLAY_RESULTS_SCHEMA_CHARS: usize = 26_000;

#[test]
fn the_schema_chat_sends_keeps_each_view_type_once() {
    let validated = generate_validated_input_schema::<DisplayResults>().expect("valid schema");
    let chars = validated.schema.as_value().to_string().len();
    assert!(
        chars <= MAX_DISPLAY_RESULTS_SCHEMA_CHARS,
        "DisplayResults sends {chars} schema characters every chat step"
    );
}

/// The schema is generated from the typed view, the same one agent sessions
/// read for `execution.views.present`: every type and widget that one names,
/// this one names too.
#[test]
fn the_schema_describes_everything_the_typed_view_accepts() {
    let validated = generate_validated_input_schema::<DisplayResults>().expect("valid schema");
    let schema = serde_json::to_value(validated.schema).expect("serialize schema");
    let typed: Value =
        serde_json::from_str(&dynamic_ui::present_view_schema()).expect("the schema is JSON");
    assert_eq!(widget_types(&schema), widget_types(&typed));
    let described = schema["$defs"].as_object().expect("shared types");
    for name in typed["$defs"].as_object().expect("shared types").keys() {
        assert!(described.contains_key(name), "{name} is not described");
    }
    for (name, definition) in typed["$defs"].as_object().expect("shared types") {
        let fields = |schema: &Value| -> Vec<String> {
            schema["properties"]
                .as_object()
                .map(|fields| fields.keys().cloned().collect())
                .unwrap_or_default()
        };
        assert_eq!(fields(&described[name]), fields(definition), "{name}");
    }
}

#[test]
fn a_view_the_schema_describes_decodes_into_the_typed_view() {
    let display = serde_json::from_value::<DisplayResults>(json!({
        "view": {
            "title": "Notes",
            "widgets": [
                { "type": "md", "markdown": "One" },
                { "type": "container", "children": [{ "type": "md", "markdown": "Two" }] }
            ]
        }
    }))
    .expect("a view of the described shape decodes");
    assert_eq!(display.view.widgets.len(), 2);
}

#[test]
fn chat_advertises_the_complete_contract() {
    let toolset = tools_for(AiHost::Chat);
    let display = toolset
        .toolset
        .request_schemas()
        .expect("request schemas")
        .into_iter()
        .find(|tool| tool.name == "DisplayResults")
        .expect("DisplayResults available");
    let schema = serde_json::to_value(display.schema).expect("serialize schema");
    assert!(schema["$defs"]["View"]["properties"]["widgets"].is_object());
    assert_local_refs_resolve(&schema, &schema);
}

#[test]
fn display_results_is_chat_only() {
    // Agent sessions present views with the harness's execution.views.present instead.
    for host in [AiHost::AgentSession, AiHost::ChannelBot, AiHost::Mcp] {
        let toolset = tools_for(host);
        assert!(
            !toolset.toolset.tools.contains_key("DisplayResults"),
            "{host:?}"
        );
    }

    let channel_tools = tools_for(AiHost::ChannelBot);
    assert!(channel_tools.toolset.tools.contains_key("SearchTools"));
    assert!(channel_tools.toolset.tools.contains_key("LoadTools"));
}

#[test]
fn a_view_that_does_not_decode_fails_the_call_without_echoing_it() {
    let error = serde_json::from_value::<DisplayResults>(json!({
        "view": { "widgets": [{ "type": "md", "markdown": "private text" }, { "type": "chart" }] }
    }))
    .expect_err("an unknown widget type");
    assert_eq!(
        error.to_string(),
        "view.widgets[1].type should be one of `md`, `timeline`, `list`, `channelMessage`, `events`, `cards`, `tags`, `agentUpdates`, `botCredential`, `container`"
    );
}
