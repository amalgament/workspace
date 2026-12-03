use super::PresentReview;
use ai_toolset::schema::generate_validated_input_schema;
use serde_json::json;

#[test]
fn review_toolset_passes_schema_validation() {
    let _ = super::toolset();
}

/// Anthropic rejects every request whose tools include a root `oneOf`,
/// `allOf` or `anyOf`, and PresentReview ships to every harness.
#[test]
fn present_review_schema_has_no_root_union() {
    let schema = serde_json::to_value(
        generate_validated_input_schema::<PresentReview>()
            .unwrap()
            .schema,
    )
    .unwrap();

    for keyword in ["oneOf", "allOf", "anyOf"] {
        assert!(schema.get(keyword).is_none(), "root {keyword}: {schema}");
    }
    assert_eq!(schema["type"], "object");
    assert!(schema["properties"]["kind"].is_object());
    assert!(schema["properties"]["title"].is_object());
    assert_eq!(schema["properties"]["drafts"]["type"], "array");
}

#[test]
fn present_review_still_decodes_kind_tagged_drafts() {
    let import: PresentReview = serde_json::from_value(json!({
        "title": "Notion import",
        "kind": "import",
        "drafts": [{"source": "notion"}],
    }))
    .unwrap();
    assert_eq!(import.0.title.as_ref(), "Notion import");

    let mismatched = serde_json::from_value::<PresentReview>(json!({
        "title": "Notion import",
        "kind": "email",
        "drafts": [{"source": "notion"}],
    }));
    assert!(mismatched.is_err());
}

#[test]
fn present_review_skips_the_offer_when_the_user_held_the_send() {
    let schema = serde_json::to_value(
        generate_validated_input_schema::<PresentReview>()
            .unwrap()
            .schema,
    )
    .unwrap();
    let description = schema["description"].as_str().unwrap();
    assert!(description.contains("\"Should I kick it off?\""));
    assert!(description.contains(
        "If they said not to send, create or import it yet, do not ask; say it is waiting on the card for them."
    ));
}

/// ShowView rides in every direct runner's first turn: its description says
/// when to show a view and where the format is, and stays short.
#[test]
fn show_view_is_short_and_points_at_its_format() {
    let schema = serde_json::to_value(
        generate_validated_input_schema::<super::ShowView>()
            .unwrap()
            .schema,
    )
    .unwrap();
    let description = schema["description"].as_str().unwrap();
    // Every in-app first turn carries it (prompt_budget.rs), so it stays
    // short, and keeps the four things it teaches.
    assert!(
        (200..=320).contains(&description.len()),
        "{} bytes",
        description.len()
    );
    for taught in [
        "Read ReadViewFormat first",
        "fix what it names and send the whole view again",
        "one-line lead-in",
        "instead of a Markdown table or long list",
    ] {
        assert!(description.contains(taught), "{taught}");
    }
    assert_eq!(schema["properties"]["view"]["type"], "object");
    assert_eq!(schema["required"], json!(["view"]));
}

#[test]
fn show_view_takes_a_view_object_and_nothing_else() {
    let shown: super::ShowView =
        serde_json::from_value(json!({"view": {"title": "Open tasks", "widgets": []}})).unwrap();
    assert_eq!(shown.view["title"], "Open tasks");
    for wrong in [
        json!({}),
        json!({"view": "a table"}),
        json!({"view": {}, "executionId": "x"}),
    ] {
        assert!(
            serde_json::from_value::<super::ShowView>(wrong.clone()).is_err(),
            "{wrong}"
        );
    }
}

/// ReadViewFormat serves the same schema `ReadCodeDocs(["PresentView"])`
/// does, as JSON, and says how ShowView takes it.
#[test]
fn read_view_format_serves_the_present_view_schema() {
    let format = super::view_format();
    let schema: serde_json::Value =
        serde_json::from_str(&dynamic_ui::present_view_schema()).unwrap();
    assert_eq!(format["schema"], schema);
    assert!(
        format["showView"]
            .as_str()
            .unwrap()
            .contains("call ShowView with that view")
    );
    // A stray actor choice is ignored, not refused.
    let _: super::ReadViewFormat =
        serde_json::from_value(json!({"acting_as": "requester"})).unwrap();
}

/// The names the agent fold draws as a view are never these tools, so the
/// view is drawn once: from the `view_<id>` call the harness presents.
#[test]
fn neither_view_tool_is_named_like_a_drawn_view() {
    for name in super::toolset().tools.keys() {
        assert!(
            !["PresentView", "DisplayResults"].contains(&name.as_str()),
            "{name}"
        );
    }
}
