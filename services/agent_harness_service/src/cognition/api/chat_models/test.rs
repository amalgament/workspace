use super::*;

/// The response lists the gateway's models in order, with names and vendor
/// headings and nothing else; an empty list (switch off) lists none.
#[test]
fn chat_models_mirror_the_gateway_list() {
    let model = |id: &str, name: &str, vendor: &str| agent::GatewayModel {
        id: id.to_owned(),
        name: name.to_owned(),
        vendor: vendor.to_owned(),
    };
    let listed = response(&agent::GatewayModels::new(vec![
        model(
            "vercel/anthropic/claude-haiku-4.5",
            "Claude Haiku 4.5",
            "Anthropic",
        ),
        model("vercel/openai/gpt-5.4", "GPT-5.4", "OpenAI"),
    ]));
    assert_eq!(
        serde_json::to_value(&listed).unwrap(),
        serde_json::json!({
            "models": [
                { "id": "vercel/anthropic/claude-haiku-4.5", "name": "Claude Haiku 4.5", "vendor": "Anthropic" },
                { "id": "vercel/openai/gpt-5.4", "name": "GPT-5.4", "vendor": "OpenAI" }
            ]
        })
    );
    assert!(
        response(&agent::GatewayModels::new(Vec::new()))
            .models
            .is_empty()
    );
}
