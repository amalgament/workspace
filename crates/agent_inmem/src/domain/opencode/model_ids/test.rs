use super::*;

#[test]
fn a_gateway_id_is_sent_without_its_prefix() {
    assert_eq!(
        wire_id("vercel/openai/gpt-6.2-sol").as_deref(),
        Some("openai/gpt-6.2-sol")
    );
    assert_eq!(
        wire_id("vercel/anthropic/claude-sonnet-5.5").as_deref(),
        Some("anthropic/claude-sonnet-5.5")
    );
    assert_eq!(wire_id("vercel/openai"), None);
    assert_eq!(wire_id("vercel/"), None);
}

#[test]
fn a_claude_chat_model_is_sent_in_the_gateways_dotted_form() {
    assert_eq!(
        wire_id("anthropic/claude-sonnet-5-5").as_deref(),
        Some("anthropic/claude-sonnet-5.5")
    );
    assert_eq!(
        wire_id("anthropic/claude-opus-5").as_deref(),
        Some("anthropic/claude-opus-5")
    );
    assert_eq!(
        wire_id("anthropic/claude-haiku-4-5").as_deref(),
        Some("anthropic/claude-haiku-4.5")
    );
}

/// Auto, routed Fireworks and Cerebras models, and nonsense have no route
/// through the metered proxy.
#[test]
fn a_model_the_proxy_cannot_serve_has_no_wire_id() {
    for model in [
        "auto",
        "fireworks/kimi-k3",
        "cerebras/gpt-oss-120b",
        "anthropic/",
        "anthropic/a/b",
        "",
    ] {
        assert_eq!(wire_id(model), None, "{model}");
    }
}

#[test]
fn config_keys_are_plain_and_never_collide_across_vendors() {
    assert_eq!(config_key("openai/gpt-6.2-sol"), "openai--gpt-6-2-sol");
    assert_eq!(
        config_key("anthropic/claude-sonnet-5.5"),
        "anthropic--claude-sonnet-5-5"
    );
    assert_eq!(config_key("x/A..B__c"), "x--a-b-c");
    assert_ne!(config_key("a/b-c"), config_key("a-b/c"));
    assert_eq!(
        opencode_model("openai/gpt-6.2-sol"),
        "anthropic/openai--gpt-6-2-sol"
    );
}
