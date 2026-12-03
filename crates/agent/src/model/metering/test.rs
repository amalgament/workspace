use super::*;
use serde_json::json;

struct UnexpectedTracking;

impl UsageTracking for UnexpectedTracking {
    fn begin(&self, _: TrackedInvocation) -> ai_usage::FinancialFuture<'_, WriteDisposition> {
        Box::pin(async { panic!("activated traffic must not use observational admission") })
    }

    fn finalize(&self, _: FinalizeInvocation) -> ai_usage::FinancialFuture<'_, WriteDisposition> {
        Box::pin(async { panic!("activated traffic must not use observational finalization") })
    }
}

#[tokio::test]
async fn activated_context_with_tracking_still_requires_funding() {
    let mut context = MeteringContext::tracking_only(
        Arc::new(UnexpectedTracking),
        UsageContext::system(ai_usage::AiFeature::Chat),
    );
    context.mode = FinancialMode::Activated;
    context.support = Arc::new(vec![profile(WireProtocol::Anthropic)]);
    let result = context
        .begin(
            ProviderModel::new("test", "model").unwrap(),
            WireProtocol::Anthropic,
            &mut json!({"max_tokens": 10}),
            None,
            None,
        )
        .await;
    assert!(matches!(
        result,
        Err(MeteringError::Financial(
            FinancialError::CapabilityUnavailable
        ))
    ));
}

fn profile(protocol: WireProtocol) -> ProviderSupport {
    ProviderSupport {
        model: ProviderModel::new("test", "model").unwrap(),
        protocol,
        input_token_ceiling: 100_000,
        output_token_ceiling: 20,
        zero_usage_is_missing: false,
        counted_on_gateway: false,
        long_tier_threshold: None,
    }
}

#[test]
fn a_chat_messages_run_id_is_its_billing_message_id() {
    let message_id = RunId::new().as_uuid();
    let usage = UsageContext::system(ai_usage::AiFeature::Chat).with_request(Some(message_id));
    let context = MeteringContext::new(
        FinancialMode::Legacy,
        FinancialCapability::Unavailable,
        usage,
        vec![],
    );
    assert_eq!(context.run_id().as_uuid(), message_id);
}

#[test]
fn clamps_wire_output_limit_before_authorization() {
    for (protocol, mut body, pointer) in [
        (
            WireProtocol::Anthropic,
            json!({"max_tokens": 50}),
            "/max_tokens",
        ),
        (
            WireProtocol::Responses,
            json!({"max_output_tokens": 50}),
            "/max_output_tokens",
        ),
        (
            WireProtocol::ChatCompletions,
            json!({"max_tokens": 50}),
            "/max_tokens",
        ),
        (
            WireProtocol::Gemini,
            json!({"generationConfig": {"maxOutputTokens": 50}}),
            "/generationConfig/maxOutputTokens",
        ),
    ] {
        let budget = profile(protocol).constrain(&mut body).unwrap();
        assert_eq!(body.pointer(pointer).unwrap(), 20);
        // The prompt is held for the request's own size, under the ceiling.
        let bytes = u64::try_from(serde_json::to_vec(&body).unwrap().len()).unwrap();
        assert_eq!(budget.input(), bytes + PROVIDER_FRAMING_TOKENS);
        assert_eq!(budget.output(), 20);
    }
}

#[test]
fn unsupported_multiplicity_and_missing_limits_fail_closed() {
    let support = profile(WireProtocol::ChatCompletions);
    assert!(
        support
            .constrain(&mut json!({"max_tokens": 20, "n": 2}))
            .is_err()
    );
    assert!(support.constrain(&mut json!({})).is_err());
    assert!(support.constrain(&mut json!({"max_tokens": 0})).is_err());
}

#[tokio::test]
async fn request_scopes_do_not_share_attribution() {
    let first = MeteringContext::new(
        FinancialMode::Activated,
        FinancialCapability::Unavailable,
        UsageContext::system(ai_usage::AiFeature::Chat),
        vec![],
    );
    let second = MeteringContext::new(
        FinancialMode::Legacy,
        FinancialCapability::Unavailable,
        UsageContext::system(ai_usage::AiFeature::Memory),
        vec![],
    );
    let a = first.run_id;
    let b = second.run_id;
    tokio::join!(
        first.scope(async {
            tokio::task::yield_now().await;
            assert_eq!(MeteringContext::current().unwrap().run_id, a);
        }),
        second.scope(async {
            tokio::task::yield_now().await;
            assert_eq!(MeteringContext::current().unwrap().run_id, b);
        })
    );
    assert!(MeteringContext::current().is_none());
}

#[test]
fn gemini_installs_the_limit_rig_omits_without_generation_config() {
    let mut body = json!({"generationConfig": null, "tools": [{"functionDeclarations": [], "codeExecution": null}]});
    profile(WireProtocol::Gemini).constrain(&mut body).unwrap();
    assert_eq!(body["generationConfig"]["maxOutputTokens"], 20);
}

#[test]
fn responses_installs_the_ceiling_when_the_limit_is_unset() {
    let mut body = json!({});
    profile(WireProtocol::Responses)
        .constrain(&mut body)
        .unwrap();
    assert_eq!(body["max_output_tokens"], 20);
}

#[test]
fn unverified_modalities_server_tools_and_cache_ttls_fail_closed() {
    for mut body in [
        json!({"max_tokens": 20, "messages": [{"content": [{"type":"image","source":{}}]}]}),
        json!({"max_tokens": 20, "tools": [{"type":"web_search_20250305"}]}),
        json!({"max_tokens": 20, "system": [{"type":"text","text":"hello","cache_control":{"type":"ephemeral","ttl":"1h"}}]}),
        json!({"max_tokens": 20, "thinking": {"budget_tokens": 25}}),
    ] {
        assert!(
            profile(WireProtocol::Anthropic)
                .constrain(&mut body)
                .is_err()
        );
    }
}

/// Answers `has_price` from a fixed set of keys.
struct PriceBook(&'static [&'static str]);
impl UsageRecorder for PriceBook {
    fn record(&self, _event: ai_usage::UsageEvent) {}
    fn has_price(&self, price_key: &str) -> bool {
        self.0.contains(&price_key)
    }
}

#[test]
fn price_keys_are_what_usage_records() {
    assert_eq!(
        price_key("anthropic/claude-haiku-5-5", ModelSpeed::Standard),
        "claude-haiku-5-5"
    );
    assert_eq!(
        price_key("anthropic/claude-opus-5-5", ModelSpeed::Fast),
        "claude-opus-5-5:fast"
    );
    assert_eq!(
        price_key("openai/gpt-6.1-sol", ModelSpeed::Ultrafast),
        "gpt-6.1-sol:ultrafast"
    );
    assert_eq!(
        price_key(
            "openrouter/anthropic/claude-haiku-4.5",
            ModelSpeed::Standard
        ),
        "openrouter/anthropic/claude-haiku-4.5"
    );
}

/// A call with no price is refused, for every feature; a priced one, and
/// usage an agent's own key pays for, are not.
#[test]
fn every_call_needs_a_price() {
    let book = PriceBook(&["claude-haiku-5-5"]);
    let chat = UsageContext::system(ai_usage::AiFeature::Chat);
    assert!(
        require_price(
            &book,
            &chat,
            "anthropic/claude-haiku-5-5",
            ModelSpeed::Standard
        )
        .is_ok()
    );
    assert!(matches!(
        require_price(&book, &chat, "anthropic/claude-opus-5", ModelSpeed::Standard),
        Err(MeteringError::Unpriced(key)) if key == "claude-opus-5"
    ));
    assert!(matches!(
        require_price(
            &book,
            &chat,
            "openrouter/deepseek/deepseek-v3.2",
            ModelSpeed::Standard
        ),
        Err(MeteringError::Unpriced(_))
    ));
    // Background features are charged too, so they need a price as well.
    let memory = UsageContext::system(ai_usage::AiFeature::Memory);
    assert!(
        require_price(
            &book,
            &memory,
            "anthropic/claude-opus-5",
            ModelSpeed::Standard
        )
        .is_err()
    );
    let mut own_key = chat.clone();
    own_key.agent_api_key_id = Some(Default::default());
    assert!(
        require_price(
            &book,
            &own_key,
            "anthropic/claude-opus-5",
            ModelSpeed::Standard
        )
        .is_ok()
    );
    // A recorder that does not answer fails closed.
    assert!(
        require_price(
            &ai_usage::NoOpUsageRecorder,
            &chat,
            "anthropic/claude-haiku-5-5",
            ModelSpeed::Standard
        )
        .is_err()
    );
}

/// The hold covers one prompt and one generation: the prompt is bounded by the
/// request's own size (plus provider framing) under the ceiling, never
/// reserved again for cache reads and writes, and output is counted once.
#[test]
fn a_budget_is_one_prompt_and_one_generation() {
    let mut support = profile(WireProtocol::Anthropic);
    support.input_token_ceiling = 200_000;
    support.output_token_ceiling = 64_000;
    let mut body = json!({"max_tokens": 1_000, "messages": [{"role": "user", "content": "hi"}]});
    let bytes = u64::try_from(serde_json::to_vec(&body).unwrap().len()).unwrap();
    let budget = support.constrain(&mut body).unwrap();
    assert_eq!(budget.input(), bytes + PROVIDER_FRAMING_TOKENS);
    assert_eq!(budget.output(), 1_000);
    assert_eq!(
        (
            budget.cache_read(),
            budget.cache_write(),
            budget.reasoning()
        ),
        (0, 0, 0)
    );
    // A large request is counted first; uncounted on a route without a
    // window, it is held for its bytes, never a fixed cap and never refused.
    let mut large = json!({"max_tokens": 1_000, "messages": [{"role": "user", "content": "x".repeat(300_000)}]});
    assert!(support.needs_count(&large));
    assert!(!support.needs_count(&body));
    assert!(support.constrain(&mut large).unwrap().input() > 300_000);
    // Remote MCP servers bill outside the token budget.
    let mut mcp = json!({"max_tokens": 1_000, "mcp_servers": [{"type": "url"}], "messages": []});
    assert!(matches!(
        support.constrain(&mut mcp),
        Err(MeteringError::Unsupported)
    ));
}

/// A prompt of `bytes` bytes, asking for 20 output tokens.
fn prompt(bytes: usize) -> Value {
    json!({"max_tokens": 20, "messages": [{"role": "user", "content": "x".repeat(bytes)}]})
}

/// A route's limits: a 1,050,000-token window, its tier if any.
fn route(long_tier_threshold: Option<u64>) -> Option<ModelLimits> {
    Some(ModelLimits {
        context_window: 1_050_000,
        max_output: 128_000,
        long_tier_threshold,
        held_window: Some(1_050_000),
    })
}

fn exact(tokens: u64) -> Option<PromptCount> {
    Some(PromptCount {
        tokens,
        exact: true,
        local: None,
    })
}

fn estimate(tokens: u64) -> Option<PromptCount> {
    Some(PromptCount {
        tokens,
        exact: false,
        local: None,
    })
}

/// A 500,000-token prompt on a model with one price is admitted, held at
/// its count with the margin: exact x 1.02 + 64, an estimate x 1.30 + 4,160.
#[test]
fn a_half_million_token_prompt_on_an_untiered_model_is_held_at_its_count() {
    let support = profile(WireProtocol::Anthropic);
    let held = support
        .constrain_with(&mut prompt(2_000_000), exact(500_000), route(None))
        .unwrap();
    assert_eq!(held.input(), 510_064);
    // An estimate is held for at least a third of the bytes: 2,000,000
    // bytes hold over 666,666, above 500,000 x 1.30 + 4,160 = 654,160.
    let mut body = prompt(2_000_000);
    let bound =
        u64::try_from(serde_json::to_vec(&body).unwrap().len()).unwrap() + PROVIDER_FRAMING_TOKENS;
    let held = support
        .constrain_with(&mut body, estimate(500_000), route(None))
        .unwrap();
    assert_eq!(held.input(), bound / 3);
    assert!(held.input() > 654_160);
}

/// An estimate of 100,000 tokens for a 400,000-byte prompt holds
/// 130,000 + 4,160, not the bytes.
#[test]
fn an_estimate_holds_its_margin_under_the_bytes() {
    let support = profile(WireProtocol::Anthropic);
    let held = support
        .constrain_with(&mut prompt(400_000), estimate(100_000), route(None))
        .unwrap();
    assert_eq!(held.input(), 134_160);
    // A local count larger than the gateway's estimate is held instead.
    let both = Some(PromptCount {
        tokens: 100_000,
        exact: false,
        local: Some(120_000),
    });
    let held = support
        .constrain_with(&mut prompt(400_000), both, route(None))
        .unwrap();
    assert_eq!(held.input(), 160_160);
    // A count is never held above the byte bound.
    let bound = support.constrain(&mut prompt(1_000)).unwrap().input();
    let held = support
        .constrain_with(&mut prompt(1_000), estimate(900), route(None))
        .unwrap();
    assert_eq!(held.input(), bound);
}

/// An estimate is held for max(estimate x 1.30 + 4,160, bytes / 3), never
/// over the bytes: an estimate of a quarter of the bytes keeps its margin,
/// one just over a fifth is raised to a third of the bytes.
#[test]
fn an_estimate_is_held_for_at_least_a_third_of_the_bytes() {
    let support = profile(WireProtocol::Anthropic);
    let mut body = prompt(400_000);
    let bound =
        u64::try_from(serde_json::to_vec(&body).unwrap().len()).unwrap() + PROVIDER_FRAMING_TOKENS;
    // bytes / 4: 100,000 x 1.30 + 4,160 = 134,160, over bytes / 3.
    let held = support
        .constrain_with(&mut body, estimate(bound / 4), route(None))
        .unwrap();
    assert_eq!(held.input(), ((bound / 4) * 130).div_ceil(100) + 4_160);
    assert!(held.input() > bound / 3);
    // Just over bytes / 5: raised to bytes / 3.
    let held = support
        .constrain_with(&mut body, estimate(bound / 5 + 1), route(None))
        .unwrap();
    assert_eq!(held.input(), bound / 3);
    // Never over the bytes, however large the estimate.
    let held = support
        .constrain_with(&mut body, estimate(bound), route(None))
        .unwrap();
    assert_eq!(held.input(), bound);
    // An exact count is not raised.
    let held = support
        .constrain_with(&mut body, exact(1_000), route(None))
        .unwrap();
    assert_eq!(held.input(), 1_084);
}

/// With no count, the prompt is held for its bytes, or the window when the
/// bytes are over it.
#[test]
fn no_count_holds_the_bytes() {
    let support = profile(WireProtocol::Anthropic);
    let mut body = prompt(400_000);
    let bytes =
        u64::try_from(serde_json::to_vec(&body).unwrap().len()).unwrap() + PROVIDER_FRAMING_TOKENS;
    let held = support
        .constrain_with(&mut body, None, route(None))
        .unwrap();
    assert_eq!(held.input(), bytes);
    let held = support
        .constrain_with(&mut prompt(2_000_000), None, route(None))
        .unwrap();
    assert_eq!(held.input(), 1_050_000);
}

/// A tiered model is refused once its count with the margin reaches the
/// tier, and admitted just under it: on the profile's tier and on the route
/// row's alike.
#[test]
fn the_tier_backstop_refuses_at_the_threshold_and_admits_just_under() {
    let mut tiered = profile(WireProtocol::Anthropic);
    tiered.long_tier_threshold = Some(272_000);
    let untiered = profile(WireProtocol::Anthropic);
    for (support, limits) in [(&tiered, route(None)), (&untiered, route(Some(272_000)))] {
        for (is_exact, count) in [
            (true, exact as fn(u64) -> Option<PromptCount>),
            (false, estimate as fn(u64) -> Option<PromptCount>),
        ] {
            let largest = PromptCount::largest_under(272_000, is_exact);
            let held = support
                .constrain_with(&mut prompt(600_000), count(largest), limits)
                .unwrap();
            assert!(held.input() < 272_000, "{held:?}");
            assert!(matches!(
                support.constrain_with(&mut prompt(600_000), count(largest + 1), limits),
                Err(MeteringError::PastStandardPrice(model)) if model == "model"
            ));
        }
    }
    // The figures: 266,602 exact (x 1.02 + 64 = 271,999), 206,030 estimated
    // (x 1.30 + 4,160 = 271,999).
    assert_eq!(PromptCount::largest_under(272_000, true), 266_602);
    assert_eq!(PromptCount::largest_under(272_000, false), 206_030);
    // A small tiered prompt is held for its bytes and admitted uncounted.
    assert!(
        tiered
            .constrain_with(&mut prompt(1_000), None, route(None))
            .is_ok()
    );
}

/// Counted or not, content the hold cannot price is still refused.
#[test]
fn unsupported_content_is_refused_with_a_count() {
    let support = profile(WireProtocol::Anthropic);
    let mut image =
        json!({"max_tokens": 20, "messages": [{"content": [{"type": "image", "source": {}}]}]});
    assert!(matches!(
        support.constrain_with(&mut image, exact(100), route(None)),
        Err(MeteringError::Unsupported)
    ));
    let mut mcp = json!({"max_tokens": 20, "mcp_servers": [{"type": "url"}], "messages": []});
    assert!(matches!(
        support.constrain_with(&mut mcp, estimate(100), route(None)),
        Err(MeteringError::Unsupported)
    ));
    let mut two = json!({"max_tokens": 20, "n": 2, "messages": []});
    assert!(matches!(
        support.constrain_with(&mut two, exact(100), route(None)),
        Err(MeteringError::Unsupported)
    ));
    let mut tier = json!({"max_tokens": 20, "service_tier": "priority", "messages": []});
    assert!(matches!(
        support.constrain_with(&mut tier, exact(100), route(None)),
        Err(MeteringError::Unsupported)
    ));
}

/// A route's window holds an uncounted prompt over it, clamps the output,
/// and a zero limit is no review at all.
#[test]
fn a_window_holds_bytes_or_window() {
    let support = profile(WireProtocol::Anthropic);
    let limits = |context_window, max_output| {
        Some(ModelLimits {
            context_window,
            max_output,
            long_tier_threshold: None,
            held_window: Some(context_window),
        })
    };
    let held = support
        .constrain_with(&mut prompt(1_000), None, limits(3_000, 8))
        .unwrap();
    assert!(held.input() > 1_000 && held.input() < 3_000, "{held:?}");
    assert_eq!(held.output(), 8);
    let held = support
        .constrain_with(&mut prompt(9_000), None, limits(3_000, 8))
        .unwrap();
    assert_eq!(held.input(), 3_000);
    for (window, output) in [(0, 8), (3_000, 0)] {
        assert!(matches!(
            support.constrain_with(&mut prompt(10), None, limits(window, output)),
            Err(MeteringError::Unsupported)
        ));
    }
}

/// The generation is held for 8,192 tokens, under a wire `max_tokens` of
/// 32,000; a thinking budget is held whole with 1,024 to answer. The wire
/// limit itself is unchanged, and a limit under 8,192 is held as it is.
#[test]
fn output_is_held_at_8192_or_the_thinking_budget() {
    let mut support = profile(WireProtocol::Anthropic);
    support.output_token_ceiling = 32_000;
    let mut cold = json!({"max_tokens": 32_000, "messages": []});
    let held = support.constrain(&mut cold).unwrap();
    assert_eq!(held.output(), OUTPUT_HOLD_TOKENS);
    assert_eq!(OUTPUT_HOLD_TOKENS, 8_192);
    assert_eq!(cold["max_tokens"], 32_000);

    let mut thinking = json!({"max_tokens": 32_000, "thinking": {"type": "enabled", "budget_tokens": 16_000}, "messages": []});
    assert_eq!(support.constrain(&mut thinking).unwrap().output(), 17_024);
    let mut small_thinking = json!({"max_tokens": 32_000, "thinking": {"type": "enabled", "budget_tokens": 2_000}, "messages": []});
    assert_eq!(
        support.constrain(&mut small_thinking).unwrap().output(),
        8_192
    );

    let mut short = json!({"max_tokens": 4_000, "messages": []});
    assert_eq!(support.constrain(&mut short).unwrap().output(), 4_000);
}
