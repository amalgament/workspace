use super::*;
use serde_json::json;

fn request(messages: &[&str]) -> Value {
    json!({
        "system": [{"type": "text", "text": "be brief"}],
        "tools": [{"name": "lookup", "input_schema": {"type": "object"}}],
        "messages": messages
            .iter()
            .map(|text| json!({"role": "user", "content": [{"type": "text", "text": text}]}))
            .collect::<Vec<_>>(),
    })
}

fn key(conversation: u128, model: &str) -> WarmKey {
    WarmKey::of(
        "macro|warm@example.invalid",
        Some(conversation),
        &ProviderModel::new("vercel", model).unwrap(),
    )
    .unwrap()
}

/// An appended request extends the one before it, whatever the
/// `cache_control` markers; a changed message (compaction), system prompt
/// or tool list does not.
#[test]
fn only_an_append_only_request_extends_the_previous_one() {
    let previous = RequestShape::of(&request(&["a", "b"]));
    assert!(RequestShape::of(&request(&["a", "b", "c"])).extends(&previous));
    assert!(RequestShape::of(&request(&["a", "b"])).extends(&previous));

    let mut moved = request(&["a", "b", "c"]);
    moved["messages"][2]["content"][0]["cache_control"] = json!({"type": "ephemeral"});
    assert!(RequestShape::of(&moved).extends(&previous));

    // Compaction rewrites the history.
    assert!(!RequestShape::of(&request(&["summary", "c"])).extends(&previous));
    assert!(!RequestShape::of(&request(&["a"])).extends(&previous));
    let mut tools = request(&["a", "b", "c"]);
    tools["tools"] = json!([]);
    assert!(!RequestShape::of(&tools).extends(&previous));
    let mut system = request(&["a", "b", "c"]);
    system["system"] = json!("be thorough");
    assert!(!RequestShape::of(&system).extends(&previous));
}

/// A recorded attempt makes its conversation warm for an extending request
/// under 240 seconds later, on the same model only, and for nothing that
/// reported no cache use.
#[test]
fn a_conversation_is_warm_only_within_the_window_on_its_model() {
    let now = Instant::now();
    let shape = RequestShape::of(&request(&["a", "b"]));
    let next = RequestShape::of(&request(&["a", "b", "c"]));
    let conversation = 0x0a9a_0000_0000_7000_8000_0000_0000_0101;
    record(
        key(conversation, "anthropic/claude-sonnet-5.5"),
        shape.clone(),
        now,
        55_000,
    );
    assert_eq!(
        cached_tokens(
            &key(conversation, "anthropic/claude-sonnet-5.5"),
            &next,
            now
        ),
        55_000
    );
    // A model switch, another conversation, the window passed.
    assert_eq!(
        cached_tokens(&key(conversation, "anthropic/claude-opus-5.5"), &next, now),
        0
    );
    assert_eq!(
        cached_tokens(
            &key(conversation + 1, "anthropic/claude-sonnet-5.5"),
            &next,
            now
        ),
        0
    );
    assert_eq!(
        cached_tokens(
            &key(conversation, "anthropic/claude-sonnet-5.5"),
            &next,
            now + WARM_WINDOW
        ),
        0
    );
    // An attempt that reported no cache leaves nothing warm.
    let quiet = conversation + 2;
    record(key(quiet, "anthropic/claude-sonnet-5.5"), shape, now, 0);
    assert_eq!(
        cached_tokens(&key(quiet, "anthropic/claude-sonnet-5.5"), &next, now),
        0
    );
    // An attempt with no conversation has no key.
    assert!(
        WarmKey::of(
            "macro|warm@example.invalid",
            None,
            &ProviderModel::new("vercel", "anthropic/claude-sonnet-5.5").unwrap()
        )
        .is_none()
    );
}
