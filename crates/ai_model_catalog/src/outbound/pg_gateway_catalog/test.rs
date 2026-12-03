use std::borrow::Cow;

use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::migrate::Migrator;

use super::*;

/// Providers with zero data retention that Vercel AI Gateway served each
/// picker model from, recorded from its public endpoints listing.
const GATEWAY_ZDR_PROVIDERS: &str = include_str!("gateway_zdr_providers.json");

/// Every allowed route pins only providers the gateway offers the model from
/// with zero data retention, per the recorded listing. A route whose
/// providers are all gone fails every call ("No available providers match
/// the 'only' filter"), so a migration that pins a provider the listing does
/// not show, or a model it does not cover, fails here: re-record the listing
/// (GET https://ai-gateway.vercel.sh/v1/models/<id>/endpoints) with the change.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn every_route_pins_providers_the_gateway_offers(pool: PgPool) {
    let recorded: serde_json::Value = serde_json::from_str(GATEWAY_ZDR_PROVIDERS).unwrap();
    let offered = recorded["zdrProviders"].as_object().unwrap();
    let routes = PgGatewayCatalogRepo::vercel(pool)
        .allowed_routes()
        .await
        .unwrap();
    assert!(!routes.is_empty());
    let mut stale = Vec::new();
    for (id, route) in &routes {
        let model = id.strip_prefix("vercel/").unwrap();
        let Some(providers) = offered.get(model).and_then(serde_json::Value::as_array) else {
            stale.push(format!("{model}: not in the recorded listing"));
            continue;
        };
        for slug in &route.providers {
            if !providers
                .iter()
                .any(|offered| offered.as_str() == Some(slug))
            {
                stale.push(format!(
                    "{model}: pins {slug}, the gateway offers it with zero data retention only from {providers:?}"
                ));
            }
        }
    }
    stale.sort();
    assert!(
        stale.is_empty(),
        "allowed ai_gateway_catalog rows pin providers the gateway does not offer:\n{}",
        stale.join("\n")
    );
}

/// The reviewed allowlist routes exactly its 18 models: the twelve Claude
/// rows, the five non-Claude models in the lineup (the six that passed the
/// capability test, less GPT-5.4 mini, hidden for launch) and Gemini 3.8
/// Flash (migration `20261128040936`). Each
/// has zero data retention and one pinned provider, except Claude Sonnet 4.5,
/// which Vercel no longer serves from Anthropic: it is pinned to bedrock then
/// vertexAnthropic (migration `20261126043251`). Every other row (the
/// models that failed or were not tested included) routes only once an
/// operator allows it.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn only_allowed_zdr_rows_route(pool: PgPool) {
    let repo = PgGatewayCatalogRepo::vercel(pool.clone());
    let routes = repo.allowed_routes().await.unwrap();
    assert_eq!(routes.len(), 18);
    assert!(routes.iter().all(|(id, route)| route.zdr
        && (route.providers.len() == 1 || id == "vercel/anthropic/claude-sonnet-4.5")));
    assert_eq!(
        routes
            .get("vercel/anthropic/claude-sonnet-4.5")
            .map(|route| (&route.providers, route.zdr)),
        Some((
            &vec!["bedrock".to_owned(), "vertexAnthropic".to_owned()],
            true
        ))
    );
    for (id, provider) in [
        ("vercel/anthropic/claude-haiku-4.5", "anthropic"),
        ("vercel/anthropic/claude-haiku-5.5", "anthropic"),
        ("vercel/anthropic/claude-opus-5.5", "anthropic"),
        ("vercel/mistral/mistral-large-4", "mistral"),
        ("vercel/deepseek/deepseek-v4.1-flash-1017", "baseten"),
        ("vercel/deepseek/deepseek-v4-pro-0813", "baseten"),
        ("vercel/zai/glm-5.3", "baseten"),
        ("vercel/minimax/minimax-m3", "fireworks"),
    ] {
        assert_eq!(
            routes.get(id).map(|route| (&route.providers, route.zdr)),
            Some((&vec![provider.to_owned()], true)),
            "{id}"
        );
    }
    // Every route carries its row's reviewed limits, and the probed window
    // when its own model passed a window probe (1.03 x the window, rounded
    // up, where the probe's refusal stated no limit).
    for (id, window, output, tier, held) in [
        (
            "vercel/mistral/mistral-large-4",
            1_048_576,
            262_144,
            None,
            None,
        ),
        (
            "vercel/deepseek/deepseek-v4.1-flash-1017",
            1_048_576,
            262_144,
            None,
            None,
        ),
        (
            "vercel/anthropic/claude-haiku-4.5",
            200_000,
            64_000,
            None,
            None,
        ),
        (
            "vercel/anthropic/claude-haiku-5.5",
            1_000_000,
            128_000,
            Some(100_000),
            None,
        ),
    ] {
        assert_eq!(
            routes.get(id).and_then(|route| route.limits),
            Some(RouteLimits {
                context_window_tokens: window,
                max_output_tokens: output,
                long_threshold_tokens: tier,
                held_window_tokens: held,
            }),
            "{id}"
        );
    }
    assert!(routes.values().all(|route| route.limits.is_some()));
    for id in [
        "vercel/anthropic/claude-fable-5",
        "vercel/anthropic/claude-opus-4.8-fast",
        "vercel/anthropic/claude-haiku-4.5-batch",
        "vercel/deepseek/deepseek-r1",
        "vercel/openai/gpt-5.5",
        "vercel/openai/gpt-5.4-mini",
        "vercel/meta/llama-3.1-70b",
        "vercel/meta/llama-4-maverick",
        "vercel/openai/gpt-5.4",
        "vercel/amazon/nova-micro",
        "vercel/moonshotai/kimi-k2.7-code",
        "vercel/alibaba/qwen3.7-plus",
        "vercel/alibaba/qwen3-coder-next",
        "vercel/google/gemini-3.5-flash",
        "vercel/zai/glm-5.3-flash",
    ] {
        assert!(!routes.contains_key(id), "{id}");
    }

    // A listed but unreviewed model has no route; allowing it opens one.
    sqlx::query!(
        "INSERT INTO ai_gateway_catalog (
            gateway, model_id, display_name, vendor_name, prompt_usd_per_mtok, completion_usd_per_mtok,
            cache_read_usd_per_mtok, cache_write_usd_per_mtok, provider_slugs, source
        ) VALUES ('vercel', 'openai/gpt-5.5', 'Test', 'Vendor', 5, 30, 0.5, 5, '{openai}', 'https://example.test')"
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        !repo
            .allowed_routes()
            .await
            .unwrap()
            .contains_key("vercel/openai/gpt-5.5")
    );
    // Allowing it without both size limits is refused by the table.
    let refused = sqlx::query!(
        "UPDATE ai_gateway_catalog
         SET allowed = true, verified_at = NOW(), verified_by = 'test'
         WHERE model_id = 'openai/gpt-5.5'"
    )
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(
        refused
            .as_database_error()
            .and_then(|error| error.constraint())
            .is_some_and(|name| name == "ai_gateway_catalog_allowed_needs_limits"),
        "{refused:?}"
    );
    sqlx::query!(
        "UPDATE ai_gateway_catalog
         SET allowed = true, verified_at = NOW(), verified_by = 'test',
             context_window_tokens = 1050000, max_output_tokens = 128000
         WHERE model_id = 'openai/gpt-5.5'"
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        repo.allowed_routes()
            .await
            .unwrap()
            .get("vercel/openai/gpt-5.5"),
        Some(&Route {
            providers: vec!["openai".to_owned()],
            zdr: true,
            limits: Some(RouteLimits {
                context_window_tokens: 1_050_000,
                max_output_tokens: 128_000,
                long_threshold_tokens: None,
                held_window_tokens: None,
            }),
        })
    );
}

/// The size limits are reviewed data with sane bounds: a window under 8k, an
/// output limit under 1k, or an output limit over the window is refused, and
/// an allowed row that lost a limit by some path the table does not check
/// (a dropped constraint) still does not route.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn model_limits_are_checked_and_required_to_route(pool: PgPool) {
    for (window, output) in [(8_191_i64, 1_024_i64), (128_000, 1_023), (128_000, 128_001)] {
        let refused = sqlx::query!(
            "UPDATE ai_gateway_catalog
             SET context_window_tokens = $1, max_output_tokens = $2
             WHERE model_id = 'amazon/nova-micro'",
            window,
            output,
        )
        .execute(&pool)
        .await
        .unwrap_err();
        assert!(
            refused
                .as_database_error()
                .and_then(|error| error.constraint())
                .is_some_and(|name| name == "ai_gateway_catalog_model_limits_sane"),
            "{window}/{output}: {refused:?}"
        );
    }
    // A long tier must start inside the window.
    let refused = sqlx::query!(
        "UPDATE ai_gateway_catalog SET context_window_tokens = 271999
         WHERE model_id = 'openai/gpt-5.4'"
    )
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(
        refused
            .as_database_error()
            .and_then(|error| error.constraint())
            .is_some_and(|name| name == "ai_gateway_catalog_tier_inside_window"),
        "{refused:?}"
    );
    // The smallest sane values are accepted.
    sqlx::query!(
        "UPDATE ai_gateway_catalog
         SET context_window_tokens = 8192, max_output_tokens = 1024
         WHERE model_id = 'amazon/nova-micro'"
    )
    .execute(&pool)
    .await
    .unwrap();
    // Fail closed in code too: with the check gone, an allowed row with no
    // limit is left out of the routes and the picker.
    sqlx::query!(
        "ALTER TABLE ai_gateway_catalog DROP CONSTRAINT ai_gateway_catalog_allowed_needs_limits"
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE ai_gateway_catalog SET max_output_tokens = NULL WHERE model_id = 'mistral/mistral-large-4'"
    )
    .execute(&pool)
    .await
    .unwrap();
    let repo = PgGatewayCatalogRepo::vercel(pool);
    let routes = repo.allowed_routes().await.unwrap();
    assert!(!routes.contains_key("vercel/mistral/mistral-large-4"));
    assert_eq!(routes.len(), 17);
    assert!(
        repo.allowed_models()
            .await
            .unwrap()
            .iter()
            .all(|model| model.route_id != "vercel/mistral/mistral-large-4")
    );
}

/// The picker list is the allowed rows, Claude first, each with its name and
/// vendor heading; an unreviewed row is not listed.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn allowed_models_list_claude_first_with_names(pool: PgPool) {
    sqlx::query!(
        "INSERT INTO ai_gateway_catalog (
            gateway, model_id, display_name, vendor_name, prompt_usd_per_mtok,
            completion_usd_per_mtok, cache_read_usd_per_mtok, cache_write_usd_per_mtok,
            provider_slugs, source
        ) VALUES ('vercel', 'openai/gpt-x', 'GPT-X', 'OpenAI', 1, 1, 1, 1, '{openai}', 'https://example.test')"
    )
    .execute(&pool)
    .await
    .unwrap();
    let models = PgGatewayCatalogRepo::vercel(pool)
        .allowed_models()
        .await
        .unwrap();
    assert_eq!(models.len(), 18);
    assert!(
        models[..12]
            .iter()
            .all(|model| model.vendor_name == "Anthropic")
    );
    assert!(
        models[12..]
            .iter()
            .all(|model| model.vendor_name != "Anthropic")
    );
    assert!(
        models
            .iter()
            .all(|model| model.route_id != "vercel/openai/gpt-x")
    );
    let haiku = models
        .iter()
        .find(|model| model.route_id == "vercel/anthropic/claude-haiku-4.5")
        .unwrap();
    assert_eq!(haiku.display_name, "Claude Haiku 4.5");
    let mistral = models
        .iter()
        .find(|model| model.route_id == "vercel/mistral/mistral-large-4")
        .unwrap();
    assert_eq!(
        (mistral.display_name.as_str(), mistral.vendor_name.as_str()),
        ("Mistral Large 4", "Mistral")
    );
    let vendors: Vec<&str> = models
        .iter()
        .map(|model| model.vendor_name.as_str())
        .collect();
    let mut sorted = vendors[12..].to_vec();
    sorted.sort_unstable();
    assert_eq!(&vendors[12..], sorted.as_slice());
}

/// A long tier added after the seed (by a later migration or an operator
/// update) reaches the route with the row's limits, so the hold sees it
/// whether or not any code list knows the model.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_tier_added_after_the_seed_reaches_the_route(pool: PgPool) {
    sqlx::query!(
        "UPDATE ai_gateway_catalog
         SET long_threshold_tokens = 150000, long_prompt_usd_per_mtok = 1.5,
             long_completion_usd_per_mtok = 9, long_cache_read_usd_per_mtok = 0.15,
             long_cache_write_usd_per_mtok = 1.5
         WHERE model_id = 'mistral/mistral-large-4'"
    )
    .execute(&pool)
    .await
    .unwrap();
    let routes = PgGatewayCatalogRepo::vercel(pool)
        .allowed_routes()
        .await
        .unwrap();
    assert_eq!(
        routes
            .get("vercel/mistral/mistral-large-4")
            .and_then(|route| route.limits)
            .and_then(|limits| limits.long_threshold_tokens),
        Some(150_000)
    );
}

/// The held window of each route, by id; `None` is bytes-only.
async fn held_windows(pool: &PgPool) -> HashMap<String, Option<u64>> {
    PgGatewayCatalogRepo::vercel(pool.clone())
        .allowed_routes()
        .await
        .unwrap()
        .into_iter()
        .map(|(id, route)| (id, route.limits.and_then(|l| l.held_window_tokens)))
        .collect()
}

/// Allow every reviewed row again (the seed's, Llama and the rows outside
/// the lineup included), so the probe tests see the probed models route.
/// The capability-test candidates have no reviewer yet and stay out.
async fn reallow_reviewed(pool: &PgPool) {
    sqlx::query!(
        "UPDATE ai_gateway_catalog SET allowed = true
         WHERE gateway = 'vercel' AND verified_at IS NOT NULL AND verified_by IS NOT NULL"
    )
    .execute(pool)
    .await
    .unwrap();
}

/// As migrated, no allowed route is window-held: the one probed model in the
/// lineup, GPT-5.4 mini, is hidden for launch, and the allowed non-Claude
/// models have a 512k or larger window and are bytes-only. Allowed again, it
/// holds at its probe (1.03 x 400,000, no limit stated).
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn no_allowed_route_is_window_held_as_migrated(pool: PgPool) {
    let held = held_windows(&pool).await;
    assert_eq!(held.len(), 18);
    assert!(held.values().all(Option::is_none), "{held:?}");
    reallow_reviewed(&pool).await;
    assert_eq!(
        held_windows(&pool).await.get("vercel/openai/gpt-5.4-mini"),
        Some(&Some(412_000))
    );
}

/// The capability-test candidates are each pinned to one US-hosted provider
/// with zero data retention, never to its lab's own endpoint. The four that
/// passed are allowed and reviewed by the test; GLM 5.3 Flash (not tested:
/// its host was at capacity) waits unreviewed. Allowed, each routes
/// bytes-only (no probe of its own).
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn the_candidates_are_us_hosted_and_only_the_passing_ones_allowed(pool: PgPool) {
    let candidates: Vec<String> = [
        "deepseek/deepseek-v4-pro-0813",
        "deepseek/deepseek-v4.1-flash-1017",
        "minimax/minimax-m3",
        "zai/glm-5.3",
        "zai/glm-5.3-flash",
    ]
    .map(str::to_owned)
    .to_vec();
    let rows = sqlx::query!(
        r#"SELECT model_id, provider_slugs, zdr, allowed, verified_by AS "verified_by?"
           FROM ai_gateway_catalog
           WHERE gateway = 'vercel' AND model_id = ANY($1)
           ORDER BY model_id COLLATE "C""#,
        &candidates[..],
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let pinned: Vec<(&str, &[String])> = rows
        .iter()
        .map(|row| (row.model_id.as_str(), row.provider_slugs.as_slice()))
        .collect();
    assert_eq!(
        pinned,
        [
            ("deepseek/deepseek-v4-pro-0813", &["baseten".to_owned()][..]),
            (
                "deepseek/deepseek-v4.1-flash-1017",
                &["baseten".to_owned()][..]
            ),
            ("minimax/minimax-m3", &["fireworks".to_owned()][..]),
            ("zai/glm-5.3", &["baseten".to_owned()][..]),
            ("zai/glm-5.3-flash", &["baseten".to_owned()][..]),
        ]
    );
    assert!(rows.iter().all(|row| row.zdr));
    let review: Vec<(&str, bool, Option<&str>)> = rows
        .iter()
        .map(|row| {
            (
                row.model_id.as_str(),
                row.allowed,
                row.verified_by.as_deref(),
            )
        })
        .collect();
    let passed = Some("capability test 2026-11-19, owner run");
    assert_eq!(
        review,
        [
            ("deepseek/deepseek-v4-pro-0813", true, passed),
            ("deepseek/deepseek-v4.1-flash-1017", true, passed),
            ("minimax/minimax-m3", true, passed),
            ("zai/glm-5.3", true, passed),
            ("zai/glm-5.3-flash", false, None),
        ]
    );
    sqlx::query!(
        "UPDATE ai_gateway_catalog
         SET allowed = true, verified_at = NOW(), verified_by = 'test'
         WHERE gateway = 'vercel' AND model_id = 'zai/glm-5.3-flash'"
    )
    .execute(&pool)
    .await
    .unwrap();
    let routes = PgGatewayCatalogRepo::vercel(pool)
        .allowed_routes()
        .await
        .unwrap();
    for (id, window, output) in [
        ("vercel/zai/glm-5.3-flash", 1_000_000, 131_000),
        ("vercel/minimax/minimax-m3", 512_000, 512_000),
    ] {
        assert_eq!(
            routes.get(id).and_then(|route| route.limits),
            Some(RouteLimits {
                context_window_tokens: window,
                max_output_tokens: output,
                long_threshold_tokens: None,
                held_window_tokens: None,
            }),
            "{id}"
        );
    }
}

/// The probe record decides the held window. A stated provider limit above
/// the row's window raises the hold to it (Moonshot: 262,144 over a recorded
/// 256,000; GPT-OSS Safeguard on bedrock: 131,072 over 128,000); one under it
/// keeps the row's window (Fireworks: 1,048,575 stated, 1,048,576 recorded;
/// Qwen3.5 Flash: 995,904 stated, 1,000,000 recorded); a probe whose refusal
/// stated no limit holds 1.03 x the window, rounded up.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn probed_routes_hold_at_or_above_the_provider_limit(pool: PgPool) {
    reallow_reviewed(&pool).await;
    let held = held_windows(&pool).await;
    for (id, window) in [
        ("vercel/moonshotai/kimi-k2.7-code", 262_144),
        ("vercel/fireworks/ember-1", 1_048_576),
        ("vercel/paperinstruments/ultramarine-1-flash", 1_048_576),
        ("vercel/mistral/ministral-3b", 131_072),
        ("vercel/spacexai/grok-build-0.1", 256_000),
        ("vercel/openai/gpt-4o-mini", 131_840),
        ("vercel/amazon/nova-micro", 131_840),
        ("vercel/alibaba/qwen3-coder-30b-a3b", 262_144),
        ("vercel/nvidia/nemotron-nano-12b-v2-vl", 131_072),
        ("vercel/meta/muse-glimmer-30b", 131_072),
        ("vercel/alibaba/qwen3.5-flash", 1_000_000),
        ("vercel/openai/gpt-oss-safeguard-120b", 131_072),
        ("vercel/openai/gpt-5.4-mini", 412_000),
        // Bedrock stated 262,144, over the row's 256,000.
        ("vercel/alibaba/qwen3-coder-next", 262_144),
    ] {
        assert_eq!(held.get(id), Some(&Some(window)), "{id}");
    }
}

/// Enforcement is per model: a cheap model on a slug where another model
/// passed is bytes-only (on bedrock, Llama 4 Maverick answered over its
/// window while four other models refused).
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_cheap_model_on_a_slug_another_model_passed_is_bytes_only(pool: PgPool) {
    reallow_reviewed(&pool).await;
    let held = held_windows(&pool).await;
    for id in [
        // openai: gpt-4o-mini and gpt-5.4-mini passed.
        "vercel/openai/gpt-4.1-mini",
        "vercel/openai/gpt-5.4-nano",
        // bedrock: nova-micro, qwen3-coder-30b-a3b, qwen3-coder-next,
        // nemotron-nano and gpt-oss-safeguard passed.
        "vercel/amazon/nova-lite",
        "vercel/nvidia/nemotron-3-super-120b-a12b",
        // alibaba: qwen3.5-flash passed.
        "vercel/alibaba/qwen3.8-flash",
        // mistral: ministral-3b passed.
        "vercel/mistral/ministral-8b",
    ] {
        assert_eq!(held.get(id), Some(&None), "{id}");
    }
}

/// The held set, exactly, with every reviewed row allowed: the fourteen
/// models whose own probe refused a prompt over their window. Every other
/// route, cheap or not, is bytes-only.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn only_the_probed_models_are_window_held(pool: PgPool) {
    reallow_reviewed(&pool).await;
    let held = held_windows(&pool).await;
    let mut window_held: Vec<&str> = held
        .iter()
        .filter(|(_, window)| window.is_some())
        .map(|(id, _)| id.as_str())
        .collect();
    window_held.sort_unstable();
    assert_eq!(
        window_held,
        [
            "vercel/alibaba/qwen3-coder-30b-a3b",
            "vercel/alibaba/qwen3-coder-next",
            "vercel/alibaba/qwen3.5-flash",
            "vercel/amazon/nova-micro",
            "vercel/fireworks/ember-1",
            "vercel/meta/muse-glimmer-30b",
            "vercel/mistral/ministral-3b",
            "vercel/moonshotai/kimi-k2.7-code",
            "vercel/nvidia/nemotron-nano-12b-v2-vl",
            "vercel/openai/gpt-4o-mini",
            "vercel/openai/gpt-5.4-mini",
            "vercel/openai/gpt-oss-safeguard-120b",
            "vercel/paperinstruments/ultramarine-1-flash",
            "vercel/spacexai/grok-build-0.1",
        ]
    );
}

/// A row with several slugs is window-held only if its model passed on
/// every slug; one slug without a passing probe of the model makes it
/// bytes-only. With both passing it holds the largest of the slugs' windows.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_multi_slug_row_with_one_unprobed_slug_is_bytes_only(pool: PgPool) {
    reallow_reviewed(&pool).await;
    sqlx::query!(
        "UPDATE ai_gateway_catalog SET provider_slugs = '{openai,azure}'
         WHERE model_id = 'openai/gpt-4o-mini'"
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(held_windows(&pool).await["vercel/openai/gpt-4o-mini"], None);
    sqlx::query!(
        "INSERT INTO ai_gateway_window_probes (
            gateway, model_id, provider_slug, probed_window_tokens, stated_limit_tokens,
            passed, probed_on, evidence
        ) VALUES ('vercel', 'openai/gpt-4o-mini', 'azure', 128000, 129000, true,
                  '2026-11-19', 'test')"
    )
    .execute(&pool)
    .await
    .unwrap();
    // openai holds 131,840 (no stated limit), azure 129,000 (stated).
    assert_eq!(
        held_windows(&pool).await["vercel/openai/gpt-4o-mini"],
        Some(131_840)
    );
}

/// Regression (stale probes must not authorize holds): a Google-like row,
/// cheap, on vertex, whose probe answered over the window (recorded failed),
/// is bytes-only; so is a model whose record is marked failed, one whose
/// window changed since its probe, and one whose record is missing; and no
/// sibling on the same slug borrows any of them.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_failed_or_stale_probe_is_bytes_only(pool: PgPool) {
    reallow_reviewed(&pool).await;
    sqlx::query!(
        "UPDATE ai_gateway_catalog
         SET prompt_usd_per_mtok = 0.1, cache_read_usd_per_mtok = 0.01,
             cache_write_usd_per_mtok = 0.1
         WHERE model_id = 'google/gemini-3.5-flash'"
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        held_windows(&pool).await["vercel/google/gemini-3.5-flash"],
        None
    );

    sqlx::query!(
        "UPDATE ai_gateway_window_probes SET passed = false
         WHERE model_id = 'amazon/nova-micro' AND provider_slug = 'bedrock'"
    )
    .execute(&pool)
    .await
    .unwrap();
    // The probed model's window changed since its probe.
    sqlx::query!(
        "UPDATE ai_gateway_catalog SET context_window_tokens = 100000
         WHERE model_id = 'openai/gpt-4o-mini'"
    )
    .execute(&pool)
    .await
    .unwrap();
    // The probed model's record is gone.
    sqlx::query!("DELETE FROM ai_gateway_window_probes WHERE model_id = 'mistral/ministral-3b'")
        .execute(&pool)
        .await
        .unwrap();
    let held = held_windows(&pool).await;
    assert_eq!(held["vercel/amazon/nova-micro"], None);
    assert_eq!(held["vercel/openai/gpt-4o-mini"], None);
    assert_eq!(held["vercel/mistral/ministral-3b"], None);
    // Siblings on those slugs, with no probe of their own, stay bytes-only:
    // another model's stale, failed or missing record never lends a hold.
    assert_eq!(held["vercel/openai/gpt-4.1-mini"], None);
    assert_eq!(held["vercel/amazon/nova-lite"], None);
    assert_eq!(held["vercel/mistral/ministral-8b"], None);
    // Other models keep their hold.
    assert_eq!(held["vercel/moonshotai/kimi-k2.7-code"], Some(262_144));
}

/// The migration that sets each model's limits and allows the
/// capability-test lineup.
const LIMITS_VERSION: i64 = 20261119062047;

/// Fail closed: the lineup is allowed only while each row is still exactly
/// what the capability test passed and review passed. A row for one of its
/// ids that differs in anything priced or routed stops the whole migration:
/// one that existed before the migration (so the candidates' insert skipped
/// it) on another provider or without zero data retention, or a seed row
/// whose output rate or long tier changed before it ran.
#[sqlx::test(migrations = false)]
async fn the_lineup_allow_refuses_a_row_unlike_the_tested_one(pool: PgPool) {
    const INSERT: &str = "INSERT INTO ai_gateway_catalog (
        gateway, model_id, display_name, vendor_name, prompt_usd_per_mtok,
        completion_usd_per_mtok, cache_read_usd_per_mtok, cache_write_usd_per_mtok,
        provider_slugs, zdr, source
    ) VALUES ";
    for (case, setup) in [
        (
            "the lab's own endpoint instead of baseten",
            format!(
                "{INSERT} ('vercel', 'zai/glm-5.3', 'GLM 5.3', 'Z.ai', 1.4, 4.4, 0.14, 1.4, \
                 '{{zai}}', true, 'https://example.test')"
            ),
        ),
        (
            "the tested provider without zero data retention",
            format!(
                "{INSERT} ('vercel', 'minimax/minimax-m3', 'MiniMax M3', 'MiniMax', 0.3, 1.2, \
                 0.06, 0.3, '{{fireworks}}', false, 'https://example.test')"
            ),
        ),
        (
            "only the output rate differs",
            "UPDATE ai_gateway_catalog SET completion_usd_per_mtok = 4.6
             WHERE model_id = 'openai/gpt-5.4-mini'"
                .to_owned(),
        ),
        (
            "only a long tier differs",
            "UPDATE ai_gateway_catalog
             SET long_threshold_tokens = 150000, long_prompt_usd_per_mtok = 1.5,
                 long_completion_usd_per_mtok = 9, long_cache_read_usd_per_mtok = 0.15,
                 long_cache_write_usd_per_mtok = 1.5
             WHERE model_id = 'openai/gpt-5.4-mini'"
                .to_owned(),
        ),
    ] {
        sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public;")
            .execute(&pool)
            .await
            .unwrap();
        let before = Migrator {
            migrations: Cow::Owned(
                MACRO_DB_MIGRATIONS
                    .iter()
                    .filter(|migration| migration.version < LIMITS_VERSION)
                    .cloned()
                    .collect(),
            ),
            ..Migrator::DEFAULT
        };
        before.run(&pool).await.unwrap();
        // The historical schema, so not checked against the current one.
        sqlx::raw_sql(&setup).execute(&pool).await.unwrap();
        let error = MACRO_DB_MIGRATIONS
            .run(&pool)
            .await
            .expect_err("the lineup allow must refuse a row unlike the tested one");
        assert!(
            error
                .to_string()
                .contains("expected 6 rows exactly as tested"),
            "{case}: {error}"
        );
    }
}
