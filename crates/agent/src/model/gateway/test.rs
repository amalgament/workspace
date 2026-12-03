use super::*;

fn anthropic_request(body: Value) -> Request<Bytes> {
    Request::builder()
        .method("POST")
        .uri("https://openrouter.ai/api/v1/messages")
        .header("x-api-key", "sk-or-test")
        .header("anthropic-version", "2023-06-01")
        .header("content-length", "999")
        .body(Bytes::from(serde_json::to_vec(&body).unwrap()))
        .unwrap()
}

fn anthropic_only() -> GatewayRoute {
    GatewayRoute {
        providers: vec!["anthropic".to_owned()],
        zdr: false,
        limits: None,
    }
}

#[test]
fn anthropic_ids_map_to_openrouter_slugs() {
    assert_eq!(
        openrouter_model_id("claude-haiku-4-5"),
        "anthropic/claude-haiku-4.5"
    );
    assert_eq!(
        openrouter_model_id("claude-haiku-5-5"),
        "anthropic/claude-haiku-5.5"
    );
    assert_eq!(
        openrouter_model_id("claude-sonnet-5-5"),
        "anthropic/claude-sonnet-5.5"
    );
    assert_eq!(
        openrouter_model_id("claude-opus-4-8"),
        "anthropic/claude-opus-4.8"
    );
    assert_eq!(
        openrouter_model_id("claude-opus-5"),
        "anthropic/claude-opus-5"
    );
    assert_eq!(
        openrouter_model_id("claude-fable-5-1"),
        "anthropic/claude-fable-5.1"
    );
    // A dated snapshot is not a major.minor version.
    assert_eq!(
        openrouter_model_id("claude-sonnet-4-5-20250929"),
        "anthropic/claude-sonnet-4-5-20250929"
    );
    assert_eq!(
        openrouter_model_id("anthropic/claude-haiku-4.5"),
        "anthropic/claude-haiku-4.5"
    );
}

#[test]
fn openrouter_request_keeps_the_anthropic_body_and_moves_the_key_to_bearer() {
    let body = json!({
        "model": "claude-haiku-4-5",
        "cache_control": { "type": "ephemeral" },
        "system": [{ "type": "text", "text": "s", "cache_control": { "type": "ephemeral" } }],
        "messages": [{ "role": "user", "content": "hi" }],
        "max_tokens": 10
    });
    let request = Gateway::OpenRouterAnthropic
        .apply(anthropic_request(body.clone()), &anthropic_only())
        .unwrap();

    assert!(request.headers().get("x-api-key").is_none());
    let auth = request.headers().get("authorization").unwrap();
    assert!(auth.is_sensitive());
    assert_eq!(auth.to_str().unwrap(), "Bearer sk-or-test");
    assert_eq!(
        request.headers().get("anthropic-version").unwrap(),
        "2023-06-01"
    );
    assert!(request.headers().get("content-length").is_none());

    let sent: Value = serde_json::from_slice(request.body()).unwrap();
    assert_eq!(sent["model"], "anthropic/claude-haiku-4.5");
    assert_eq!(
        sent["provider"],
        json!({
            "order": ["anthropic"],
            "only": ["anthropic"],
            "allow_fallbacks": false,
            "data_collection": "deny"
        })
    );
    // Everything that makes caching and tool loading work is untouched.
    for key in ["cache_control", "system", "messages", "max_tokens"] {
        assert_eq!(sent[key], body[key], "{key} changed");
    }
}

#[test]
fn a_request_without_a_key_or_model_is_refused() {
    let no_model = anthropic_request(json!({ "messages": [] }));
    assert!(matches!(
        Gateway::OpenRouterAnthropic.apply(no_model, &anthropic_only()),
        Err(GatewayError::NoModel)
    ));

    let (mut parts, body) = anthropic_request(json!({ "model": "claude-haiku-4-5" })).into_parts();
    parts.headers.remove("x-api-key");
    assert!(matches!(
        Gateway::OpenRouterAnthropic.apply(Request::from_parts(parts, body), &anthropic_only()),
        Err(GatewayError::NoKey)
    ));
}

#[test]
fn fast_mode_is_refused_through_the_gateway() {
    let fast = anthropic_request(json!({ "model": "claude-opus-4-8", "speed": "fast" }));
    assert!(matches!(
        Gateway::OpenRouterAnthropic.apply(fast, &anthropic_only()),
        Err(GatewayError::FastUnsupported)
    ));
}

/// The call goes to the route's providers and no others, in its order, with
/// zero data retention when the route asks for it; an empty route sends
/// nothing.
#[test]
fn the_route_sets_the_providers_and_data_policy() {
    let route = GatewayRoute {
        providers: vec!["deepinfra".to_owned(), "together".to_owned()],
        zdr: true,
        limits: None,
    };
    let request = Gateway::OpenRouterAnthropic
        .apply(
            anthropic_request(json!({ "model": "claude-haiku-4-5" })),
            &route,
        )
        .unwrap();
    let sent: Value = serde_json::from_slice(request.body()).unwrap();
    assert_eq!(
        sent["provider"],
        json!({
            "order": ["deepinfra", "together"],
            "only": ["deepinfra", "together"],
            "allow_fallbacks": false,
            "data_collection": "deny",
            "zdr": true
        })
    );

    let empty = GatewayRoute {
        providers: vec![],
        zdr: false,
        limits: None,
    };
    assert!(matches!(
        Gateway::OpenRouterAnthropic.apply(
            anthropic_request(json!({ "model": "claude-haiku-4-5" })),
            &empty
        ),
        Err(GatewayError::NoRoute)
    ));
}

#[test]
fn a_route_is_keyed_by_the_recorded_id() {
    let request = anthropic_request(json!({ "model": "claude-haiku-5-5" }));
    assert_eq!(
        Gateway::OpenRouterAnthropic.route_id(&request).unwrap(),
        "openrouter/anthropic/claude-haiku-5.5"
    );
}

/// A caller's OpenRouter routing fields never reach OpenRouter: they could
/// serve another model, or the model elsewhere, than the one priced.
#[test]
fn caller_routing_fields_are_removed() {
    let request = Gateway::OpenRouterAnthropic
        .apply(
            anthropic_request(json!({
                "model": "claude-haiku-4-5",
                "models": ["openai/gpt-6-astra"],
                "route": "fallback",
                "transforms": ["middle-out"],
                "preset": "p",
                "plugins": [{ "id": "web" }],
                "reasoning": { "effort": "high" },
                "provider": { "order": ["bedrock"] },
                "max_tokens": 10
            })),
            &anthropic_only(),
        )
        .unwrap();
    let sent: Value = serde_json::from_slice(request.body()).unwrap();
    for field in [
        "models",
        "route",
        "transforms",
        "preset",
        "plugins",
        "reasoning",
    ] {
        assert!(sent.get(field).is_none(), "{field} was sent");
    }
    assert_eq!(sent["provider"]["only"], json!(["anthropic"]));
    assert_eq!(sent["max_tokens"], 10);
}

fn vercel_request(body: Value) -> Request<Bytes> {
    Request::builder()
        .method("POST")
        .uri("https://ai-gateway.vercel.sh/v1/messages")
        .header("x-api-key", "vck-test")
        .header("anthropic-version", "2023-06-01")
        .header("anthropic-beta", "fine-grained-tool-streaming-2025-05-14")
        .header("content-length", "999")
        .body(Bytes::from(serde_json::to_vec(&body).unwrap()))
        .unwrap()
}

fn anthropic_zdr() -> GatewayRoute {
    GatewayRoute {
        providers: vec!["anthropic".to_owned()],
        zdr: true,
        limits: None,
    }
}

/// Through Vercel, Claude keeps Anthropic's body (caching, thinking, deferred
/// tools), the key moves to a bearer token, and Vercel's options ask for zero
/// data retention from the route's providers only, with no region.
#[test]
fn vercel_request_keeps_the_anthropic_body_and_asks_for_zdr() {
    let body = json!({
        "model": "claude-haiku-4-5",
        "cache_control": { "type": "ephemeral" },
        "system": [{ "type": "text", "text": "s", "cache_control": { "type": "ephemeral" } }],
        "thinking": { "type": "enabled", "budget_tokens": 1000 },
        "tools": [{ "name": "t", "input_schema": {}, "defer_loading": true }],
        "messages": [{ "role": "user", "content": "hi" }],
        "max_tokens": 10
    });
    let request = Gateway::VercelAnthropic
        .apply(vercel_request(body.clone()), &anthropic_zdr())
        .unwrap();

    assert!(request.headers().get("x-api-key").is_none());
    let auth = request.headers().get("authorization").unwrap();
    assert!(auth.is_sensitive());
    assert_eq!(auth.to_str().unwrap(), "Bearer vck-test");
    assert!(request.headers().get("anthropic-beta").is_some());
    assert!(request.headers().get("content-length").is_none());

    let sent: Value = serde_json::from_slice(request.body()).unwrap();
    assert_eq!(sent["model"], "anthropic/claude-haiku-4.5");
    assert_eq!(
        sent["providerOptions"],
        json!({
            "gateway": {
                "order": ["anthropic"],
                "only": ["anthropic"],
                "zeroDataRetention": true
            }
        })
    );
    for key in [
        "cache_control",
        "system",
        "thinking",
        "tools",
        "messages",
        "max_tokens",
    ] {
        assert_eq!(sent[key], body[key], "{key} changed");
    }
    assert!(sent.get("provider").is_none());
}

/// A route without zero data retention, or with no providers, never sends.
#[test]
fn vercel_refuses_a_route_without_zdr() {
    for route in [
        GatewayRoute {
            providers: vec!["anthropic".to_owned()],
            zdr: false,
            limits: None,
        },
        GatewayRoute {
            providers: vec![],
            zdr: true,
            limits: None,
        },
    ] {
        assert!(matches!(
            Gateway::VercelAnthropic.apply(
                vercel_request(json!({ "model": "claude-haiku-4-5", "max_tokens": 1 })),
                &route
            ),
            Err(GatewayError::NoRoute)
        ));
    }
}

#[test]
fn vercel_refuses_fast_mode_and_requests_without_a_key() {
    assert!(matches!(
        Gateway::VercelAnthropic.apply(
            vercel_request(json!({ "model": "claude-opus-5-5", "speed": "fast" })),
            &anthropic_zdr()
        ),
        Err(GatewayError::FastUnsupported)
    ));
    let (mut parts, body) = vercel_request(json!({ "model": "claude-haiku-4-5" })).into_parts();
    parts.headers.remove("x-api-key");
    assert!(matches!(
        Gateway::VercelAnthropic.apply(Request::from_parts(parts, body), &anthropic_zdr()),
        Err(GatewayError::NoKey)
    ));
}

/// A caller's own Vercel options or model fallbacks never reach Vercel.
#[test]
fn vercel_replaces_caller_routing_options() {
    let request = Gateway::VercelAnthropic
        .apply(
            vercel_request(json!({
                "model": "claude-haiku-4-5",
                "models": ["openai/gpt-6-astra"],
                "provider": { "order": ["bedrock"] },
                "providerOptions": {
                    "gateway": { "order": ["bedrock"], "zeroDataRetention": false },
                    "anthropic": { "thinking": { "type": "enabled" } }
                },
                "max_tokens": 10
            })),
            &anthropic_zdr(),
        )
        .unwrap();
    let sent: Value = serde_json::from_slice(request.body()).unwrap();
    assert!(sent.get("models").is_none());
    assert!(sent.get("provider").is_none());
    assert_eq!(
        sent["providerOptions"],
        json!({ "gateway": { "order": ["anthropic"], "only": ["anthropic"], "zeroDataRetention": true } })
    );
}

/// Route ids are the recorded ids: Claude in Vercel's dotted form, another
/// vendor's id as it is.
#[test]
fn vercel_route_ids_and_metered_identity() {
    for (wire, id) in [
        ("claude-haiku-4-5", "vercel/anthropic/claude-haiku-4.5"),
        ("claude-opus-5", "vercel/anthropic/claude-opus-5"),
        ("openai/gpt-5.5", "vercel/openai/gpt-5.5"),
        ("google/gemini-3.8-flash", "vercel/google/gemini-3.8-flash"),
    ] {
        let request = vercel_request(json!({ "model": wire }));
        assert_eq!(Gateway::VercelAnthropic.route_id(&request).unwrap(), id);
        let (provider, model) = Gateway::VercelAnthropic.metered_identity(wire);
        assert_eq!(format!("{provider}/{model}"), id);
    }
}

/// Another vendor's model gets the conversation without what only Claude
/// reads: cache breakpoints, thinking, effort, deferred tool loading and
/// Anthropic beta headers. Tool references become the tool names as text.
#[test]
fn vercel_strips_anthropic_only_features_for_other_vendors() {
    for model in ["openai/gpt-5.5", "google/gemini-3.8-flash"] {
        let request = Gateway::VercelAnthropic
            .apply(
                vercel_request(json!({
                    "model": model,
                    "cache_control": { "type": "ephemeral" },
                    "thinking": { "type": "adaptive" },
                    "output_config": { "effort": "high" },
                    "system": [{ "type": "text", "text": "s", "cache_control": { "type": "ephemeral" } }],
                    "tools": [{ "name": "t", "input_schema": {}, "defer_loading": true, "cache_control": { "type": "ephemeral" } }],
                    "messages": [
                        { "role": "user", "content": [{ "type": "text", "text": "hi", "cache_control": { "type": "ephemeral" } }] },
                        { "role": "assistant", "content": [
                            { "type": "thinking", "thinking": "x", "signature": "s" },
                            { "type": "redacted_thinking", "data": "y" },
                            { "type": "tool_use", "id": "u1", "name": "search", "input": {} }
                        ] },
                        { "role": "user", "content": [{
                            "type": "tool_result", "tool_use_id": "u1",
                            "content": [{ "type": "tool_reference", "tool_name": "t" }]
                        }] }
                    ],
                    "max_tokens": 10
                })),
                &GatewayRoute {
                    providers: vec!["vendor".to_owned()],
                    zdr: true,
                    limits: None,
                },
            )
            .unwrap();
        assert!(request.headers().get("anthropic-beta").is_none());
        let sent: Value = serde_json::from_slice(request.body()).unwrap();
        assert_eq!(sent["model"], model);
        for field in ["cache_control", "thinking", "output_config"] {
            assert!(sent.get(field).is_none(), "{model}: {field} was sent");
        }
        assert!(sent["system"][0].get("cache_control").is_none());
        assert!(sent["tools"][0].get("defer_loading").is_none());
        assert!(sent["tools"][0].get("cache_control").is_none());
        assert!(
            sent["messages"][0]["content"][0]
                .get("cache_control")
                .is_none()
        );
        assert_eq!(
            sent["messages"][1]["content"],
            json!([{ "type": "tool_use", "id": "u1", "name": "search", "input": {} }])
        );
        assert_eq!(
            sent["messages"][2]["content"][0]["content"],
            json!([{ "type": "text", "text": "Loaded tool: t" }])
        );
        assert_eq!(
            sent["providerOptions"]["gateway"]["only"],
            json!(["vendor"])
        );
        assert_eq!(
            sent["providerOptions"]["gateway"]["zeroDataRetention"],
            json!(true)
        );
    }
}

#[test]
fn vercel_reported_cost_is_read_from_either_spelling() {
    assert_eq!(
        vercel_reported_cost(&json!({ "provider_metadata": { "gateway": { "cost": "0.0012" } } })),
        Some("0.0012".to_owned())
    );
    assert_eq!(
        vercel_reported_cost(&json!({ "providerMetadata": { "gateway": { "cost": 0.5 } } })),
        Some("0.5".to_owned())
    );
    assert_eq!(vercel_reported_cost(&json!({ "usage": {} })), None);
}

#[test]
fn gateway_ids_are_recognized() {
    assert!(is_gateway_metered("openrouter/anthropic/claude-haiku-4.5"));
    assert!(is_gateway_metered("vercel/openai/gpt-5.5"));
    assert!(!is_gateway_metered("anthropic/claude-haiku-4-5"));
    assert!(!is_gateway_metered("claude-haiku-4-5"));
}

#[test]
fn estimated_counts_are_recognized_in_either_spelling() {
    assert!(count_is_estimate(&json!({
        "input_tokens": 10,
        "provider_metadata": { "gateway": { "countTokens": { "estimated": true } } }
    })));
    assert!(count_is_estimate(&json!({
        "input_tokens": 10,
        "providerMetadata": { "gateway": { "countTokens": { "estimated": true, "reason": "no_anthropic_endpoint" } } }
    })));
    assert!(!count_is_estimate(&json!({
        "input_tokens": 10,
        "providerMetadata": { "gateway": { "countTokens": { "estimated": false } } }
    })));
    assert!(!count_is_estimate(&json!({ "input_tokens": 10 })));
}

/// Snake-case gateway options and Anthropic's region field never reach
/// Vercel: either could route the call elsewhere or at a regional price.
#[test]
fn vercel_drops_routing_aliases_and_region() {
    let request = Gateway::VercelAnthropic
        .apply(
            vercel_request(json!({
                "model": "claude-haiku-4-5",
                "provider_options": { "gateway": { "order": ["bedrock"] } },
                "inference_geo": "us",
                "max_tokens": 10
            })),
            &anthropic_zdr(),
        )
        .unwrap();
    let sent: Value = serde_json::from_slice(request.body()).unwrap();
    assert!(sent.get("provider_options").is_none());
    assert!(sent.get("inference_geo").is_none());
    assert_eq!(
        sent["providerOptions"]["gateway"]["only"],
        json!(["anthropic"])
    );
}

fn picker_model(id: &str, name: &str, vendor: &str) -> GatewayModel {
    GatewayModel {
        id: id.to_owned(),
        name: name.to_owned(),
        vendor: vendor.to_owned(),
    }
}

/// Only `vercel/<vendor>/<model>` ids are offered, in the order given.
#[test]
fn picker_lists_keep_only_vercel_ids() {
    let models = GatewayModels::new(vec![
        picker_model(
            "vercel/anthropic/claude-haiku-4.5",
            "Claude Haiku 4.5",
            "Anthropic",
        ),
        picker_model("openrouter/openai/gpt-5.4", "GPT-5.4", "OpenAI"),
        picker_model("vercel/gpt-5.4", "GPT-5.4", "OpenAI"),
        picker_model("vercel/openai/gpt-5.4", "GPT-5.4", "OpenAI"),
    ]);
    assert_eq!(
        models.ids(),
        ["vercel/anthropic/claude-haiku-4.5", "vercel/openai/gpt-5.4"]
    );
    assert_eq!(
        models.get("vercel/openai/gpt-5.4").unwrap().vendor,
        "OpenAI"
    );
    assert!(models.get("openrouter/openai/gpt-5.4").is_none());
}

/// Publishing reports a change only for a different list; the picker sees
/// none of it unless Claude is routed through Vercel (not in tests).
#[test]
fn publishing_detects_changes_and_stays_hidden_while_off() {
    let list = vec![picker_model("vercel/openai/gpt-5.4", "GPT-5.4", "OpenAI")];
    set_gateway_models(list.clone());
    assert!(!set_gateway_models(list));
    assert_eq!(picker::published_models().ids(), ["vercel/openai/gpt-5.4"]);
    let before = picker::published_models().generation();
    assert!(set_gateway_models(vec![picker_model(
        "vercel/google/gemini-3.5-flash",
        "Gemini 3.5 Flash",
        "Google",
    )]));
    assert_eq!(picker::published_models().generation(), before + 1);
    assert!(gateway_models().ids().is_empty());
}

/// Only `vercel/` ids depend on the gateway; with it off they are refused.
#[test]
fn only_vercel_ids_need_the_gateway() {
    assert!(model_offered("anthropic/claude-haiku-4-5"));
    assert!(model_offered("openai/gpt-5.5"));
    assert!(!model_offered("vercel/openai/gpt-5.4"));
    assert!(!model_offered("vercel/anthropic/claude-haiku-4.5"));
}

/// The direct id is the inverse of the Vercel id for every Claude id, so one
/// rule names a model both ways; other vendors and unconverted ids map to
/// nothing.
#[test]
fn a_vercel_claude_id_maps_back_to_its_direct_id() {
    for direct in [
        "claude-haiku-4-5",
        "claude-haiku-5-5",
        "claude-sonnet-4-6",
        "claude-sonnet-5-5",
        "claude-opus-4-8",
        "claude-opus-5",
        "claude-opus-5-5",
        "claude-fable-5-1",
    ] {
        assert_eq!(
            direct_anthropic_id(&vercel_model_id(direct)).as_deref(),
            Some(direct)
        );
    }
    for other in [
        "openai/gpt-5.5",
        "google/gemini-3.8-flash",
        "anthropic/claude-haiku-4-5",
        "claude-haiku-4-5",
        "anthropic/",
    ] {
        assert_eq!(direct_anthropic_id(other), None, "{other}");
    }
}
