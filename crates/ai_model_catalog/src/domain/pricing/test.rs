use super::*;

/// `$x` per million tokens as picodollars per token.
fn per_mtok(dollars_e6: u64) -> u64 {
    dollars_e6
}

fn rates(prompt: u64, completion: u64, cache_read: Option<u64>, cache_write: Option<u64>) -> Rates {
    Rates {
        prompt,
        completion,
        cache_read,
        cache_write,
    }
}

#[test]
fn parses_plain_decimals_exactly() {
    assert_eq!(parse_usd_per_token("0"), Ok(0));
    assert_eq!(parse_usd_per_token("0.000003"), Ok(3_000_000));
    assert_eq!(parse_usd_per_token("0.00000002"), Ok(20_000));
    assert_eq!(parse_usd_per_token("0.0000003"), Ok(300_000));
    assert_eq!(parse_usd_per_token("0.000000000001"), Ok(1));
    assert_eq!(parse_usd_per_token("1"), Ok(1_000_000_000_000));
    assert_eq!(parse_usd_per_token("1."), Ok(1_000_000_000_000));
}

#[test]
fn rounds_digits_past_a_picodollar_up() {
    assert_eq!(parse_usd_per_token("0.0000000000001"), Ok(1));
    assert_eq!(parse_usd_per_token("0.0000030000001"), Ok(3_000_001));
    assert_eq!(parse_usd_per_token("0.0000030000000000"), Ok(3_000_000));
}

#[test]
fn refuses_anything_but_a_plain_nonnegative_decimal() {
    for text in [
        "",
        "-1",
        "-0.000001",
        "3e-6",
        ".5",
        "0.0.1",
        " 0.1",
        "0,1",
        "abc",
    ] {
        assert_eq!(
            parse_usd_per_token(text),
            Err(PriceError::NotDecimal),
            "{text:?}"
        );
    }
    assert_eq!(parse_usd_per_token("1000"), Err(PriceError::OutOfRange));
    assert_eq!(
        parse_usd_per_token("99999999999999999999999"),
        Err(PriceError::OutOfRange)
    );
}

#[test]
fn highest_takes_the_dearest_rate_in_each_dimension() {
    let a = EndpointPrice {
        base: rates(3_000_000, 15_000_000, Some(300_000), None),
        ..EndpointPrice::default()
    };
    let b = EndpointPrice {
        base: rates(2_000_000, 16_000_000, None, Some(3_750_000)),
        ..EndpointPrice::default()
    };
    let price = CatalogPrice::highest(&[a, b]).unwrap();
    assert_eq!(
        price.base,
        rates(3_000_000, 16_000_000, Some(300_000), Some(3_750_000))
    );
    assert_eq!(price.long, None);
    assert_eq!(price.endpoints, 2);
    assert_eq!(CatalogPrice::highest(&[]), None);
}

#[test]
fn long_tier_starts_at_the_lowest_threshold_and_is_never_below_base() {
    // A: base 3/15, over 200k 6/22.5. B: base 4/14, no override.
    let a = EndpointPrice {
        base: rates(3_000_000, 15_000_000, None, None),
        overrides: vec![(200_000, rates(6_000_000, 22_500_000, None, None))],
        ..EndpointPrice::default()
    };
    let b = EndpointPrice {
        base: rates(4_000_000, 14_000_000, None, None),
        overrides: vec![(128_000, rates(4_500_000, 14_000_000, None, None))],
        ..EndpointPrice::default()
    };
    let price = CatalogPrice::highest(&[a, b]).unwrap();
    assert_eq!(price.base, rates(4_000_000, 15_000_000, None, None));
    assert_eq!(
        price.long,
        Some(LongRates {
            threshold_tokens: 127_999,
            rates: rates(6_000_000, 22_500_000, None, None),
        })
    );
}

#[test]
fn an_override_from_the_first_token_is_base() {
    let a = EndpointPrice {
        base: rates(1_000_000, 5_000_000, None, None),
        overrides: vec![(0, rates(2_000_000, 1_000_000, None, None))],
        ..EndpointPrice::default()
    };
    let price = CatalogPrice::highest(&[a]).unwrap();
    assert_eq!(price.base, rates(2_000_000, 5_000_000, None, None));
    assert_eq!(price.long, None);
}

#[test]
fn unbilled_charges_are_collected_from_every_endpoint() {
    let mut a = EndpointPrice::default();
    a.unbilled.insert("request".into());
    let mut b = EndpointPrice::default();
    b.unbilled.insert("image".into());
    let price = CatalogPrice::highest(&[a, b]).unwrap();
    assert_eq!(
        price.unbilled.into_iter().collect::<Vec<_>>(),
        vec!["image".to_owned(), "request".to_owned()]
    );
}

#[test]
fn standard_message_on_claude_haiku_4_5_through_openrouter() {
    // $1 in, $5 out, $0.10 cache read, $1.25 cache write, plus 5.5%:
    // 8 + 15,250 + 15,360 + 8,500 = 39,118 microdollars, times 1.055.
    let price = CatalogPrice::highest(&[EndpointPrice {
        base: rates(
            per_mtok(1_000_000),
            per_mtok(5_000_000),
            Some(100_000),
            Some(1_250_000),
        ),
        ..EndpointPrice::default()
    }])
    .unwrap();
    let pico = price.request_cost_pico(STANDARD_MESSAGE, DEFAULT_FEE_BPS);
    assert_eq!(pico, 41_269_490_000);
    assert_eq!(Tier::of_message_cost(pico), Tier::Medium);
    assert_eq!(price.request_cost_pico(STANDARD_MESSAGE, 0), 39_118_000_000);
}

#[test]
fn a_model_without_cache_prices_bills_reads_as_input_and_writes_at_1_25x() {
    let price = CatalogPrice::highest(&[EndpointPrice {
        base: rates(100_000, 400_000, None, None),
        ..EndpointPrice::default()
    }])
    .unwrap();
    // Reads at input, writes at 1.25x input: (8 + 153,600) x 0.1
    // + 12,200 x 0.125 + 1,700 x 0.4 = 15,360.8 + 1,525 + 680 microdollars.
    assert_eq!(price.request_cost_pico(STANDARD_MESSAGE, 0), 17_565_800_000);
}

#[test]
fn the_standard_message_crosses_a_100k_long_tier() {
    // Haiku 5.5: base 0.10/0.50/0.01/0.125, 5x above 100k.
    let price = CatalogPrice {
        base: rates(100_000, 500_000, Some(10_000), Some(125_000)),
        long: Some(LongRates {
            threshold_tokens: 100_000,
            rates: rates(500_000, 2_500_000, Some(50_000), Some(625_000)),
        }),
        endpoints: 1,
        unbilled: BTreeSet::new(),
        providers: Vec::new(),
    };
    // 8 x 0.5 + 12,200 x 0.625 + 153,600 x 0.05 + 1,700 x 2.5 microdollars.
    assert_eq!(price.request_cost_pico(STANDARD_MESSAGE, 0), 19_559_000_000);
    let short = RequestShape {
        input: 100_000,
        cache_write: 0,
        cache_read: 0,
        output: 0,
    };
    assert_eq!(price.request_cost_pico(short, 0), 10_000_000_000);
}

#[test]
fn the_fee_rounds_up() {
    let price = CatalogPrice::highest(&[EndpointPrice {
        base: rates(1, 0, None, None),
        ..EndpointPrice::default()
    }])
    .unwrap();
    let one = RequestShape {
        input: 1,
        cache_write: 0,
        cache_read: 0,
        output: 0,
    };
    assert_eq!(price.request_cost_pico(one, DEFAULT_FEE_BPS), 2);
}

#[test]
fn tiers_split_at_one_five_and_twenty_five_cents() {
    let cent = PICO_PER_USD / 100;
    assert_eq!(Tier::of_message_cost(0), Tier::Cheap);
    assert_eq!(Tier::of_message_cost(cent - 1), Tier::Cheap);
    assert_eq!(Tier::of_message_cost(cent), Tier::Medium);
    assert_eq!(Tier::of_message_cost(5 * cent - 1), Tier::Medium);
    assert_eq!(Tier::of_message_cost(5 * cent), Tier::Expensive);
    assert_eq!(Tier::of_message_cost(25 * cent - 1), Tier::Expensive);
    assert_eq!(Tier::of_message_cost(25 * cent), Tier::Premium);
    for tier in [Tier::Cheap, Tier::Medium, Tier::Expensive, Tier::Premium] {
        assert_eq!(Tier::parse(tier.as_str()), Some(tier));
    }
    assert_eq!(Tier::parse("free"), None);
    assert!(Tier::Cheap < Tier::Premium);
}

fn host(provider: &str, quantization: &str, prompt: u64) -> EndpointPrice {
    EndpointPrice {
        provider: provider.to_owned(),
        quantization: Some(quantization.to_owned()),
        base: rates(prompt, 4 * prompt, Some(prompt / 10), None),
        ..EndpointPrice::default()
    }
}

fn tags(set: &[EndpointPrice]) -> Vec<&str> {
    set.iter().map(|e| e.provider.as_str()).collect()
}

#[test]
fn claude_runs_only_on_anthropic_at_list_price() {
    // Shaped like Haiku 4.5's endpoints on 2026-11-07.
    let endpoints = [
        host("azure/global", "unknown", 1_000_000),
        host("amazon-bedrock/us", "unknown", 1_100_000),
        host("anthropic", "unknown", 1_000_000),
        host("google-vertex/us-east5", "unknown", 1_100_000),
    ];
    let set = provider_set(&endpoints, "anthropic");
    assert_eq!(tags(&set), vec!["anthropic"]);
    assert_eq!(CatalogPrice::highest(&set).unwrap().base.prompt, 1_000_000);
    // No Anthropic endpoint: no set, so the model cannot be priced or run.
    assert!(provider_set(&endpoints[..2], "anthropic").is_empty());
}

#[test]
fn open_models_use_the_cheapest_full_precision_hosts_within_the_band() {
    // Shaped like DeepSeek V3.2's tool endpoints on 2026-11-07.
    let endpoints = [
        host("phala", "unknown", 1_000_000),
        host("atlas-cloud/fp8", "fp8", 260_000),
        host("deepinfra/fp4", "fp4", 200_000),
        host("gmicloud/fp8", "fp8", 209_000),
        host("siliconflow/fp8", "fp8", 259_000),
        host("other/fp8", "fp8", 250_000),
    ];
    let set = provider_set(&endpoints, "deepseek");
    // fp4 is left out, unlabelled phala ranks after labelled hosts, and only
    // the cheapest serves (allow_fallbacks false), so the set is that one.
    assert_eq!(tags(&set), vec!["gmicloud/fp8"]);
    let price = CatalogPrice::highest(&set).unwrap();
    assert_eq!(price.base.prompt, 209_000);
    assert_eq!(price.providers, vec!["gmicloud/fp8"]);
}

#[test]
fn low_precision_is_used_only_when_nothing_else_is_offered() {
    let endpoints = [
        host("a/fp4", "fp4", 300_000),
        host("b/int4", "INT4", 200_000),
    ];
    assert_eq!(tags(&provider_set(&endpoints, "qwen")), vec!["b/int4"]);
}

#[test]
fn untagged_endpoints_cannot_be_named_and_are_left_out() {
    let endpoints = [host("", "fp8", 100_000), host("a", "fp8", 200_000)];
    assert_eq!(tags(&provider_set(&endpoints, "qwen")), vec!["a"]);
    assert!(provider_set(&[host("", "fp8", 1)], "qwen").is_empty());
}

#[test]
fn flex_and_priority_tiers_are_used_only_when_nothing_else_is_offered() {
    // Shaped like GPT-5 mini's endpoints on 2026-11-07.
    let mut flex = host("openai/flex", "unknown", 125_000);
    flex.service_tier = Some("flex".to_owned());
    let mut priority = host("openai/priority", "unknown", 250_000);
    priority.service_tier = Some("priority".to_owned());
    let endpoints = [
        flex.clone(),
        host("azure", "unknown", 250_000),
        host("openai", "unknown", 250_000),
        priority,
    ];
    // A tie at 250k: the vendor's own endpoint wins.
    assert_eq!(tags(&provider_set(&endpoints, "openai")), vec!["openai"]);
    assert_eq!(tags(&provider_set(&[flex], "openai")), vec!["openai/flex"]);
}

#[test]
fn known_full_precision_ranks_ahead_of_unlabelled_hosts() {
    let endpoints = [
        host("cheap-unknown", "unknown", 100_000),
        host("labelled/fp8", "fp8", 110_000),
        host("new-label", "fp5", 100_000),
        host("nvidia/nvfp4", "nvfp4", 90_000),
    ];
    assert_eq!(
        tags(&provider_set(&endpoints, "qwen")),
        vec!["labelled/fp8"]
    );
    // With no labelled host, unlabelled ones are used before low precision.
    assert_eq!(
        tags(&provider_set(&endpoints[..1], "qwen")),
        vec!["cheap-unknown"]
    );
    let mut missing = host("missing", "x", 100_000);
    missing.quantization = None;
    assert_eq!(
        tags(&provider_set(
            &[missing, host("nvidia/nvfp4", "nvfp4", 1)],
            "qwen"
        )),
        vec!["missing"]
    );
}

#[test]
fn first_party_matching_ignores_case() {
    let endpoints = [
        host("Anthropic", "unknown", 1_000_000),
        host("azure", "unknown", 1),
    ];
    assert_eq!(
        tags(&provider_set(&endpoints, "ANTHROPIC")),
        vec!["Anthropic"]
    );
}
