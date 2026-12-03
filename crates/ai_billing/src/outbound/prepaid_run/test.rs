use super::*;

#[sqlx::test(migrator = "macro_db_migrator::MACRO_DB_MIGRATIONS")]
async fn a_prepaid_run_carries_one_scope_and_is_closed_after_an_error(pool: PgPool) {
    // Closing a run is local; nothing here may reach the platform.
    let platform = Arc::new(AuthServiceClient::new(
        "unused".to_owned(),
        "http://127.0.0.1:9".to_owned(),
    ));
    let funding: Arc<dyn FundedRuns> = Arc::new(PrepaidRun::new(pool.clone(), platform.clone()));
    let usage = UsageContext::new(
        ai_usage::AiFeature::AgentSession,
        "macro|turn@example.com".to_owned().try_into().unwrap(),
    );
    let (run_id, result) = agent::run_funded(Some(&funding), usage, async {
        let scope = MeteringContext::current().expect("the run has a financial scope");
        // A spawned subagent that carries the scope stays in the same run.
        let carried = tokio::spawn(MeteringContext::carry(MeteringContext::current(), async {
            MeteringContext::current().map(|scope| scope.run_id())
        }))
        .await
        .unwrap();
        assert_eq!(carried, Some(scope.run_id()));
        (scope.run_id(), Err::<(), _>("provider failed"))
    })
    .await;
    assert!(result.is_err());
    let ledger = PgPlatformFunding::new(pool, platform);
    // The marker is already durable, which fences later reservations, and the
    // settlement worker will find the run.
    assert!(!ledger.close_run(run_id).await.unwrap());
    assert_eq!(
        ledger.pending_closed_runs(None, 10).await.unwrap(),
        vec![run_id]
    );
}

/// Every funded Claude model is served direct and through the gateway, on the
/// Anthropic wire, under the hold-bounding ceilings.
#[test]
fn funded_supports_cover_each_claude_model_both_ways() {
    let supports = funded_supports();
    // Counted Vercel Claude, the sixteen other vendors' models with a long
    // tier, direct and OpenRouter Claude, and the all-model profile.
    assert_eq!(
        supports.len(),
        FUNDED_CLAUDE.len() * 3 + VERCEL_ONLY_CLAUDE.len() + 16 + 1
    );
    for (direct, gateway) in FUNDED_CLAUDE {
        for model in [
            ProviderModel::new("anthropic", direct).unwrap(),
            ProviderModel::new("openrouter", gateway).unwrap(),
        ] {
            let support = supports
                .iter()
                .find(|support| support.model == model)
                .unwrap_or_else(|| panic!("{model:?} is not funded"));
            assert_eq!(support.protocol, WireProtocol::Anthropic);
            assert_eq!(support.input_token_ceiling, INPUT_TOKEN_CEILING);
            assert_eq!(support.output_token_ceiling, OUTPUT_TOKEN_CEILING);
        }
    }
}

/// Through Vercel every model is covered, on the Anthropic wire under the
/// same ceilings: the allowlist and the published rate gate it. No other
/// provider is covered wholesale.
#[test]
fn vercel_models_are_covered_by_one_profile() {
    let supports = funded_supports();
    for model in [
        "anthropic/claude-haiku-4.5",
        "anthropic/claude-opus-5.5",
        "openai/gpt-5.5",
        "google/gemini-3.8-flash",
    ] {
        let model = ProviderModel::new("vercel", model).unwrap();
        let support = supports
            .iter()
            .find(|support| support.covers(&model, WireProtocol::Anthropic))
            .unwrap_or_else(|| panic!("{model:?} is not covered"));
        assert_eq!(support.input_token_ceiling, INPUT_TOKEN_CEILING);
        assert_eq!(support.output_token_ceiling, OUTPUT_TOKEN_CEILING);
        // An all-zero usage block through Vercel is unresolved, not free.
        assert!(support.zero_usage_is_missing);
        assert!(
            !supports
                .iter()
                .any(|support| support.covers(&model, WireProtocol::Responses))
        );
    }
    for model in [
        ProviderModel::new("anthropic", "claude-fable-5").unwrap(),
        ProviderModel::new("openrouter", "openai/gpt-5.5").unwrap(),
    ] {
        assert!(
            !supports
                .iter()
                .any(|support| support.covers(&model, WireProtocol::Anthropic)),
            "{model:?}"
        );
    }
}

/// Direct and OpenRouter Haiku 5.5 still lack a funded rate profile.
#[test]
fn haiku_5_5_is_not_funded() {
    let supports = funded_supports();
    for model in [
        ProviderModel::new("anthropic", "claude-haiku-5-5").unwrap(),
        ProviderModel::new("openrouter", "anthropic/claude-haiku-5.5").unwrap(),
    ] {
        assert!(
            supports.iter().all(|support| support.model != model),
            "{model:?}"
        );
    }
}

/// The profile a Vercel call for `model` runs under: the first that covers.
fn vercel_profile(model: &str) -> ProviderSupport {
    let model = ProviderModel::new("vercel", model).unwrap();
    funded_supports()
        .into_iter()
        .find(|support| support.covers(&model, WireProtocol::Anthropic))
        .unwrap_or_else(|| panic!("{model:?} is not covered"))
}

/// Exactly these Vercel models are counted on the gateway: the Claude
/// models, as a literal list. No other vendor's model, and no direct or
/// OpenRouter profile, is marked.
#[test]
fn only_vercel_claude_profiles_are_counted_on_the_gateway() {
    let expected = [
        "anthropic/claude-haiku-4.5",
        "anthropic/claude-haiku-5.5",
        "anthropic/claude-opus-4.5",
        "anthropic/claude-opus-4.6",
        "anthropic/claude-opus-4.7",
        "anthropic/claude-opus-4.8",
        "anthropic/claude-opus-5",
        "anthropic/claude-opus-5.5",
        "anthropic/claude-sonnet-4.5",
        "anthropic/claude-sonnet-4.6",
        "anthropic/claude-sonnet-5",
        "anthropic/claude-sonnet-5.5",
    ];
    let supports = funded_supports();
    let mut counted: Vec<&str> = supports
        .iter()
        .filter(|support| support.counted_on_gateway)
        .map(|support| {
            assert_eq!(support.model.provider(), "vercel");
            support.model.model()
        })
        .collect();
    counted.sort_unstable();
    assert_eq!(counted, expected);
    for vercel in expected {
        let model = ProviderModel::new("vercel", vercel).unwrap();
        assert!(vercel_profile(vercel).counts_on_gateway(&model), "{vercel}");
    }
    for model in [
        "openai/gpt-5.5",
        "google/gemini-3.8-flash",
        "spacexai/grok-4.5",
        "anthropic/claude-fable-5",
    ] {
        let id = ProviderModel::new("vercel", model).unwrap();
        assert!(!vercel_profile(model).counts_on_gateway(&id), "{model}");
    }
}

/// `(model_id, long_threshold_tokens)` for every seed row of
/// `ai_gateway_catalog`, read from the migration that seeds it.
fn catalog_seed() -> Vec<(String, Option<u64>)> {
    let sql = include_str!(
        "../../../../macro_db_client/migrations/20261114204831_ai_gateway_catalog.sql"
    );
    let rows: Vec<_> = sql
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("('"))
        .map(|row| {
            // model_id, display, vendor, 4 base rates, long_threshold, ...
            let fields: Vec<&str> = row.split(", ").collect();
            let model = fields[0].trim_end_matches('\'').to_owned();
            assert!(model.contains('/'), "not a catalog row: {row}");
            let threshold = match fields[7] {
                "NULL" => None,
                tokens => Some(tokens.parse::<u64>().expect(row)),
            };
            (model, threshold)
        })
        .collect();
    assert_eq!(rows.len(), 81, "the catalog seed changed; review its tiers");
    rows
}

/// Tiers set on production catalog rows by operator SQL rather than the
/// seed: the GPT-6 rows were added after it. Long rates at what Vercel
/// bills GPT-6 (its `/v1/models` list price x 1.25, as the rate files), above
/// 272,000 prompt tokens:
///
/// ```sql
/// UPDATE ai_gateway_catalog SET long_threshold_tokens = 272000,
///   long_prompt_usd_per_mtok = 5, long_completion_usd_per_mtok = 18.75,
///   long_cache_read_usd_per_mtok = 0.25, long_cache_write_usd_per_mtok = 6.25,
///   updated_at = now()
/// WHERE gateway = 'vercel' AND model_id = 'openai/gpt-6.2-sol';
/// -- openai/gpt-6.1-terra: 2.5, 9.375, 0.125, 3.125
/// -- openai/gpt-6-luna:    0.25, 0.9375, 0.025, 0.3125
/// ```
const OPERATOR_TIERS: [(&str, u64); 3] = [
    ("openai/gpt-6-luna", 272_000),
    ("openai/gpt-6.1-terra", 272_000),
    ("openai/gpt-6.2-sol", 272_000),
];

/// The long-tier table next to the profiles is exactly the catalog seed's
/// tiers plus the operator-set ones, so a tier cannot be added to the
/// catalog without a guard here.
#[test]
fn the_long_tier_table_matches_the_catalog_seed() {
    let mut seeded: Vec<(String, u64)> = catalog_seed()
        .into_iter()
        .filter_map(|(model, threshold)| Some((model, threshold?)))
        .chain(
            OPERATOR_TIERS
                .iter()
                .map(|(model, threshold)| ((*model).to_owned(), *threshold)),
        )
        .collect();
    seeded.sort();
    let mut table: Vec<(String, u64)> = VERCEL_LONG_TIERS
        .iter()
        .map(|(model, threshold)| ((*model).to_owned(), *threshold))
        .collect();
    table.sort();
    assert_eq!(table, seeded);
}

/// Every tiered catalog model is guarded at its tier by its own profile,
/// and each GPT-6 model at 272,000: a count whose hold reaches the tier is
/// refused, one just under it is admitted. Untiered models carry no tier.
#[test]
fn every_tiered_model_is_guarded_at_its_tier() {
    let mut tiered = 0;
    let catalog = catalog_seed().into_iter().chain(
        OPERATOR_TIERS
            .iter()
            .map(|(model, threshold)| ((*model).to_owned(), Some(*threshold))),
    );
    for (model, threshold) in catalog {
        let profile = vercel_profile(&model);
        assert_eq!(profile.input_token_ceiling, INPUT_TOKEN_CEILING, "{model}");
        assert_eq!(profile.long_tier_threshold, threshold, "{model}");
        if threshold.is_some() {
            tiered += 1;
        }
    }
    assert_eq!(tiered, VERCEL_LONG_TIERS.len());
    for model in [
        "openai/gpt-6.2-sol",
        "openai/gpt-6.1-terra",
        "openai/gpt-6-luna",
    ] {
        let profile = vercel_profile(model);
        assert_eq!(profile.long_tier_threshold, Some(272_000), "{model}");
        assert!(!profile.counted_on_gateway, "{model}");
        let largest = agent::PromptCount::largest_under(272_000, false);
        let count = |tokens| {
            Some(agent::PromptCount {
                tokens,
                exact: false,
                local: None,
            })
        };
        let held = profile
            .constrain_with(
                &mut request(600_000, 32_000),
                count(largest),
                limits(1_050_000, 128_000),
            )
            .unwrap();
        assert!(held.input() < 272_000, "{model}");
        assert!(matches!(
            profile.constrain_with(
                &mut request(600_000, 32_000),
                count(largest + 1),
                limits(1_050_000, 128_000)
            ),
            Err(agent::MeteringError::PastStandardPrice(name)) if name == model
        ));
        assert_eq!(funded_prompt_ceiling(model), Some(largest), "{model}");
    }
    // About 200 KB to GPT-6 with an honest estimate (four bytes a token):
    // held at max(50,000 x 1.30 + 4,160, bytes / 3), under the tier, so it
    // runs at the standard price.
    let sol = vercel_profile("openai/gpt-6.2-sol");
    let honest = Some(agent::PromptCount {
        tokens: 50_000,
        exact: false,
        local: None,
    });
    let held = sol
        .constrain_with(
            &mut request(200_000, 32_000),
            honest,
            limits(1_050_000, 128_000),
        )
        .unwrap();
    assert_eq!(held.input(), 69_160);
    assert!(held.input() < 272_000);
}

/// A model's reviewed limits as its gateway route carries them (values from
/// the `ai_gateway_catalog_model_limits` migration).
fn limits(context_window: u64, max_output: u64) -> Option<agent::ModelLimits> {
    Some(agent::ModelLimits {
        context_window,
        max_output,
        long_tier_threshold: None,
        held_window: Some(context_window),
    })
}

/// A request of about `bytes` prompt bytes asking for `max_tokens`.
fn request(bytes: usize, max_tokens: u64) -> serde_json::Value {
    serde_json::json!({
        "max_tokens": max_tokens,
        "messages": [{"role": "user", "content": "x".repeat(bytes)}],
    })
}

/// The published immutable rate for `file` (`testdata/rates`, a copy of a published rate), as
/// the hold prices it: the same `TokenRates::ceiling` every hold uses.
fn published_rate(file: &str) -> ai_usage::financial::TokenRates {
    let rates: serde_json::Value = serde_json::from_str(match file {
        "gpt-5.4-mini" => {
            include_str!("../../../testdata/rates/vercel-openai-gpt-5-4-mini.json")
        }
        "nova-micro" => {
            include_str!("../../../testdata/rates/vercel-amazon-nova-micro.json")
        }
        "gpt-5.4" => {
            include_str!("../../../testdata/rates/vercel-openai-gpt-5-4.json")
        }
        "sonnet-5.5" => include_str!(
            "../../../testdata/rates/vercel-anthropic-claude-sonnet-5-5.json"
        ),
        other => panic!("no rate file for {other}"),
    })
    .unwrap();
    assert_eq!(rates["supplierFeeBps"], 0);
    let tokens = &rates["providerTokens"];
    let rate = |key: &str| tokens[key].as_u64().unwrap();
    ai_usage::financial::TokenRates {
        input: rate("inputPicoUsdPerToken"),
        output: rate("outputPicoUsdPerToken"),
        cache_read: rate("cacheReadPicoUsdPerToken"),
        cache_write: rate("cacheWritePicoUsdPerToken"),
        reasoning: rate("reasoningPicoUsdPerToken"),
    }
}

/// The window bound: a model whose prompt was not counted is held for the
/// smaller of its bytes and its own context window, priced at its published
/// rate with the prompt family at its dearest rate. GPT-5.4 mini (400,000
/// window, $0.75 in, $4.50 out) past its window holds $0.444; a small prompt
/// holds only its bytes, never the whole window. No price gate applies.
#[test]
fn an_uncounted_model_is_held_for_its_window_at_its_rate() {
    let mini = vercel_profile("openai/gpt-5.4-mini");
    let mini_limits = limits(400_000, 128_000);
    let mut large = request(500_000, 32_000);
    assert!(mini.needs_count(&large));
    let held = mini.constrain_with(&mut large, None, mini_limits).unwrap();
    // Output is held at 8,192 under the 32,000 wire limit.
    assert_eq!((held.input(), held.output()), (400_000, 8_192));
    let hold = published_rate("gpt-5.4-mini").ceiling(held).unwrap();
    // 400,000 x $0.75/M + 8,192 x $4.50/M = $0.30 + $0.036864.
    assert_eq!(hold.units(), 336_864_000_000);

    // Under the window: its bytes.
    let mut tools_turn = request(250_000, 32_000);
    let held = mini
        .constrain_with(&mut tools_turn, None, mini_limits)
        .unwrap();
    assert!(held.input() > 250_000 && held.input() < 251_000, "{held:?}");

    // A small turn holds its bytes, not the window.
    let mut small = request(2_000, 32_000);
    let held = mini.constrain_with(&mut small, None, mini_limits).unwrap();
    assert!(held.input() < 3_000, "{held:?}");

    // GPT-5.4 ($2.50 in, over the old window-hold price) is held the same way.
    let gpt = vercel_profile("openai/gpt-5.4");
    let held = gpt
        .constrain_with(
            &mut request(500_000, 32_000),
            None,
            limits(200_000, 128_000),
        )
        .unwrap();
    assert_eq!(held.input(), 200_000);
}

/// The clamp: the wire output limit is the smaller of the funded ceiling and
/// the model's own maximum (Nova Micro's 8,192, under the 10,000 its
/// provider refuses above), checked against the thinking budget after
/// clamping. Nova Micro past its 128,000 window holds $0.00562688.
#[test]
fn max_tokens_is_clamped_to_the_model_before_the_thinking_check() {
    let nova = vercel_profile("amazon/nova-micro");
    let nova_limits = limits(128_000, 8_192);
    let mut one_word = request(4, 32_000);
    let held = nova
        .constrain_with(&mut one_word, None, nova_limits)
        .unwrap();
    assert_eq!(one_word["max_tokens"], 8_192);
    assert_eq!(held.output(), 8_192);

    let mut large = request(300_000, 32_000);
    let held = nova.constrain_with(&mut large, None, nova_limits).unwrap();
    assert_eq!((held.input(), held.output()), (128_000, 8_192));
    // 128,000 x $0.035/M + 8,192 x $0.14/M.
    assert_eq!(
        published_rate("nova-micro").ceiling(held).unwrap().units(),
        5_626_880_000
    );

    // A thinking budget at the clamped limit leaves no room to answer.
    let mut thinking = request(4, 32_000);
    thinking["thinking"] = serde_json::json!({"type": "enabled", "budget_tokens": 8_192});
    assert!(matches!(
        nova.constrain_with(&mut thinking, None, nova_limits),
        Err(agent::MeteringError::Unsupported)
    ));
    thinking["thinking"]["budget_tokens"] = serde_json::json!(4_096);
    assert!(
        nova.constrain_with(&mut thinking, None, nova_limits)
            .is_ok()
    );
}

/// The long tier: GPT-5.4's price doubles above 271,999 prompt tokens, and
/// a funded call settles at its one base rate. A prompt held under the tier
/// runs at that rate; one held at or past it is refused, even though the
/// model's 1,050,000 window would bound it. A count brings a large prompt
/// back under the tier.
#[test]
fn a_long_tier_model_is_never_held_past_its_tier() {
    let gpt = vercel_profile("openai/gpt-5.4");
    assert_eq!(gpt.long_tier_threshold, Some(271_999));
    let gpt_limits = limits(1_050_000, 128_000);
    let mut under = request(260_000, 32_000);
    let held = gpt.constrain_with(&mut under, None, gpt_limits).unwrap();
    assert!(held.input() < 271_999, "{held:?}");
    let rate = published_rate("gpt-5.4");
    assert_eq!(rate.input, 2_500_000, "the base rate, not the long one");
    let mut over = request(300_000, 32_000);
    assert!(matches!(
        gpt.constrain_with(&mut over, None, gpt_limits),
        Err(agent::MeteringError::PastStandardPrice(model)) if model == "openai/gpt-5.4"
    ));
    let estimate = Some(agent::PromptCount {
        tokens: 100_000,
        exact: false,
        local: None,
    });
    let held = gpt.constrain_with(&mut over, estimate, gpt_limits).unwrap();
    assert_eq!(held.input(), 134_160);
}

/// Regression, under-hold: an uncounted prompt on a route without
/// reviewed limits, or with a window no probe of the model's own passed, is
/// held for its bytes, never a fixed cap or the recorded window: the
/// platform refuses a quote too large for the payer instead.
#[test]
fn an_uncounted_prompt_without_a_probed_window_is_held_for_its_bytes() {
    let mini = vercel_profile("openai/gpt-5.4-mini");
    let mut large = request(250_000, 32_000);
    let held = mini.constrain_with(&mut large, None, None).unwrap();
    assert!(held.input() > 250_000 && held.input() < 251_000, "{held:?}");
    assert!(held.input() > INPUT_TOKEN_CEILING);

    let unprobed = Some(agent::ModelLimits {
        context_window: 128_000,
        max_output: 128_000,
        long_tier_threshold: None,
        held_window: None,
    });
    let mut large = request(250_000, 32_000);
    let held = mini.constrain_with(&mut large, None, unprobed).unwrap();
    assert!(held.input() > 250_000 && held.input() < 251_000, "{held:?}");

    let mut small = request(2_000, 64_000);
    assert!(mini.constrain_with(&mut small, None, None).is_ok());
    assert_eq!(small["max_tokens"], OUTPUT_TOKEN_CEILING);
}

/// Through the real Claude profiles: a large prompt is counted, held at the
/// exact count x 1.02 + 64 (never over its bytes), and only a tiered model
/// (Haiku 5.5 at 100,000, Sonnet 4.5 at 200,000) refuses past its tier.
#[test]
fn the_real_claude_profiles_hold_at_the_count() {
    let exact = |tokens| {
        Some(agent::PromptCount {
            tokens,
            exact: true,
            local: None,
        })
    };
    for vercel in [
        "anthropic/claude-haiku-4.5",
        "anthropic/claude-sonnet-5.5",
        "anthropic/claude-opus-5.5",
    ] {
        let profile = vercel_profile(vercel);
        assert!(profile.counted_on_gateway, "{vercel}");
        assert_eq!(profile.long_tier_threshold, None, "{vercel}");
        let mut large = request(2_000_000, 64_000);
        assert!(profile.needs_count(&large));
        let held = profile
            .constrain_with(&mut large, exact(500_000), limits(1_000_000, 64_000))
            .unwrap();
        assert_eq!(held.input(), 510_064, "{vercel}");
    }
    for (vercel, threshold) in [
        ("anthropic/claude-haiku-5.5", 100_000),
        ("anthropic/claude-sonnet-4.5", 200_000),
    ] {
        let profile = vercel_profile(vercel);
        let largest = agent::PromptCount::largest_under(threshold, true);
        assert_eq!(funded_prompt_ceiling(vercel), Some(largest), "{vercel}");
        let mut large = request(500_000, 64_000);
        assert!(
            profile
                .constrain_with(&mut large, exact(largest), limits(1_000_000, 64_000))
                .is_ok()
        );
        assert!(matches!(
            profile.constrain_with(&mut large, exact(largest + 1), limits(1_000_000, 64_000)),
            Err(agent::MeteringError::PastStandardPrice(_))
        ));
    }
    assert_eq!(
        funded_prompt_ceiling("anthropic/claude-haiku-5-5"),
        Some(97_975)
    );
}

/// A long tier that reaches the route row after the seed, on a model no
/// code list knows as tiered, still guards it: the all-model profile
/// refuses a prompt held at or past it, and admits one under it.
#[test]
fn a_tier_only_on_the_route_row_still_guards_the_prompt() {
    assert!(
        !VERCEL_LONG_TIERS
            .iter()
            .any(|(model, _)| *model == "openai/gpt-5.4-mini")
    );
    let mini = vercel_profile("openai/gpt-5.4-mini");
    let tiered = Some(agent::ModelLimits {
        context_window: 400_000,
        max_output: 128_000,
        long_tier_threshold: Some(150_000),
        held_window: Some(400_000),
    });
    let mut over = request(250_000, 32_000);
    assert!(matches!(
        mini.constrain_with(&mut over, None, tiered),
        Err(agent::MeteringError::PastStandardPrice(_))
    ));
    let mut under = request(100_000, 32_000);
    assert!(mini.constrain_with(&mut under, None, tiered).is_ok());
}

/// An agent keeps its prompt under the same backstop the funded profile
/// refuses past; a model with one price has no ceiling at all.
#[test]
fn the_funded_prompt_ceiling_is_the_profiles() {
    for model in [
        "anthropic/claude-haiku-5-5",
        "anthropic/claude-haiku-5.5",
        "vercel/anthropic/claude-haiku-5.5",
    ] {
        assert_eq!(funded_prompt_ceiling(model), Some(97_975), "{model}");
    }
    assert_eq!(funded_prompt_ceiling("anthropic/claude-sonnet-5-5"), None);
    assert_eq!(
        funded_prompt_ceiling("anthropic/claude-sonnet-4-5"),
        Some(agent::PromptCount::largest_under(200_000, true))
    );
    assert_eq!(
        funded_prompt_ceiling("openai/gpt-5.4"),
        Some(agent::PromptCount::largest_under(271_999, false))
    );
    assert_eq!(funded_prompt_ceiling("openai/gpt-5.5"), None);
}

/// Realistic holds on Claude Sonnet 5.5 ($2 in, $10 out, $0.10 cache read,
/// $2.50 cache write), at a test conversion of provider cost to credits: 25,000 cold tokens hold about 32 credits; 60,000 with 55,000
/// cached about 22; 150,000 with 145,000 cached about 24. Output is held at
/// 8,192; cached tokens at the cache-read rate, the rest at the dearest
/// prompt rate.
#[test]
fn sonnet_5_5_realistic_holds_land_near_the_owners_examples() {
    let rate = published_rate("sonnet-5.5");
    let credits = |prompt: u64, cached: u64| {
        let budget = ai_usage::financial::TrustedTokenUsage::from_disjoint(
            prompt - cached,
            agent::OUTPUT_HOLD_TOKENS,
            cached,
            0,
            0,
        );
        let micros = rate.ceiling(budget).unwrap().units().div_ceil(1_000_000);
        micros.div_ceil(4_560)
    };
    for (prompt, cached, expected) in [
        (25_000, 0, 32),
        (60_000, 55_000, 22),
        (150_000, 145_000, 24),
    ] {
        let held = credits(prompt, cached);
        assert!(
            held.abs_diff(expected) <= 1,
            "{prompt}/{cached}: {held} credits"
        );
    }
}
