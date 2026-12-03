use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

async fn source(server: &MockServer) -> OpenRouterSource {
    OpenRouterSource::with_base(format!("{}/api/v1/", server.uri())).unwrap()
}

#[tokio::test]
async fn lists_models_with_valid_ids_and_their_tool_support() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [
                { "id": "openai/gpt-test", "name": "GPT Test", "context_length": 400000,
                  "supported_parameters": ["tools", "tool_choice"] },
                { "id": "vendor/plain", "name": "Plain", "context_length": 0 },
                { "id": "bad id with spaces", "name": "Bad" }
            ]
        })))
        .mount(&server)
        .await;
    let models = source(&server).await.models().await.unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id.as_str(), "openai/gpt-test");
    assert!(models[0].supports_tools);
    assert_eq!(models[0].context_length, Some(400_000));
    assert!(!models[1].supports_tools);
    assert_eq!(models[1].context_length, None);
}

#[tokio::test]
async fn reads_tool_endpoints_with_overrides_and_unbilled_charges() {
    let server = MockServer::start().await;
    // Shaped like OpenRouter's answer for anthropic/claude-sonnet-4.5 (2026-11-07).
    Mock::given(method("GET"))
        .and(path("/api/v1/models/anthropic/claude-test/endpoints"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "id": "anthropic/claude-test", "endpoints": [
                { "tag": "anthropic", "quantization": "unknown", "pricing": {
                    "prompt": "0.000003", "completion": "0.000015", "web_search": "0.01",
                    "input_cache_read": "0.0000003", "input_cache_write": "0.00000375",
                    "input_cache_write_1h": "0.000006", "discount": 0,
                    "overrides": [{ "min_prompt_tokens": 200000, "prompt": "0.000006",
                                    "completion": "0.0000225", "input_cache_read": "0.0000006" }]
                  },
                  "supported_parameters": ["tools", "reasoning"] },
                { "service_tier": "flex", "pricing": { "prompt": "0.000004", "completion": "0.00002", "request": "0.001",
                               "image": "0" },
                  "supported_parameters": ["tools"] },
                { "pricing": { "prompt": "0.0001", "completion": "0.0001" },
                  "supported_parameters": ["temperature"] }
            ] }
        })))
        .mount(&server)
        .await;
    let id = OpenRouterModelId::new("anthropic/claude-test").unwrap();
    let endpoints = source(&server).await.tool_endpoints(&id).await.unwrap();
    // The endpoint without tools is left out.
    assert_eq!(endpoints.len(), 2);
    assert_eq!(
        endpoints[0].base,
        Rates {
            prompt: 3_000_000,
            completion: 15_000_000,
            cache_read: Some(300_000),
            cache_write: Some(3_750_000),
        }
    );
    // Missing override keys keep the base rate.
    assert_eq!(
        endpoints[0].overrides,
        vec![(
            200_000,
            Rates {
                prompt: 6_000_000,
                completion: 22_500_000,
                cache_read: Some(600_000),
                cache_write: Some(3_750_000),
            }
        )]
    );
    assert!(endpoints[0].unbilled.is_empty());
    assert_eq!(endpoints[0].provider, "anthropic");
    assert_eq!(endpoints[0].quantization.as_deref(), Some("unknown"));
    assert_eq!(endpoints[1].provider, "");
    assert_eq!(endpoints[1].service_tier.as_deref(), Some("flex"));
    assert_eq!(
        endpoints[1].unbilled,
        BTreeSet::from(["request".to_owned()])
    );
}

#[tokio::test]
async fn an_unreadable_rate_fails_the_model_instead_of_pricing_it_low() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/models/openrouter/auto/endpoints"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "endpoints": [
                { "pricing": { "prompt": "-1", "completion": "-1" }, "supported_parameters": ["tools"] }
            ] }
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/models/vendor/missing/endpoints"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "endpoints": [ { "pricing": { "completion": "0.1" }, "supported_parameters": ["tools"] } ] }
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/models/vendor/down/endpoints"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let source = source(&server).await;
    for (model, malformed) in [
        ("openrouter/auto", true),
        ("vendor/missing", true),
        ("vendor/down", false),
    ] {
        let id = OpenRouterModelId::new(model).unwrap();
        let error = source.tool_endpoints(&id).await.unwrap_err();
        assert_eq!(
            matches!(error, CatalogError::SourceMalformed),
            malformed,
            "{model}"
        );
    }
}

#[test]
fn reasoning_bills_at_the_dearer_output_rate() {
    let pricing = HashMap::from([
        ("prompt".to_owned(), json!("0.000001")),
        ("completion".to_owned(), json!("0.000002")),
        ("internal_reasoning".to_owned(), json!("0.000004")),
    ]);
    assert_eq!(endpoint_price(&pricing).unwrap().base.completion, 4_000_000);
}
