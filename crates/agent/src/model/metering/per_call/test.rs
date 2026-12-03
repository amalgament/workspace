use super::*;
use ai_usage::financial::{TrustedTokenUsage, UnresolvedReason};
use ai_usage::{AiFeature, UsageEvent};
use std::sync::Mutex;

#[derive(Default)]
struct Recorder(Mutex<Vec<UsageEvent>>);
impl UsageRecorder for Recorder {
    fn record(&self, event: UsageEvent) {
        self.0.lock().unwrap().push(event);
    }
}

fn setup(model: &str, speed: ModelSpeed) -> (PerCallUsage, Arc<Recorder>) {
    let recorder = Arc::new(Recorder::default());
    let usage = UsageContext::new(
        AiFeature::Chat,
        "macro|speed@example.com".to_owned().try_into().unwrap(),
    );
    (
        PerCallUsage::new(recorder.clone(), usage, model, speed),
        recorder,
    )
}

#[test]
fn prices_delivered_tier_and_each_calls_inclusive_prompt() {
    let (pricing, recorder) = setup("openai/gpt-6-astra", ModelSpeed::Ultrafast);
    for (input, cached, tier) in [
        (270_000, 2_000, "ultrafast"),
        (270_000, 2_001, "ultrafast"),
        (1, 0, "default"),
    ] {
        pricing
            .record(
                UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(input, 10, cached, 0, 5)),
                Some(tier),
            )
            .unwrap();
    }
    let events = recorder.0.lock().unwrap();
    assert_eq!(
        events.iter().map(|e| e.model.as_str()).collect::<Vec<_>>(),
        [
            "gpt-6-astra:ultrafast",
            "gpt-6-astra:ultrafast:long",
            "gpt-6-astra"
        ]
    );
    assert!(matches!(
        events[0].amount,
        UsageAmount::Tokens {
            output: 15,
            cache_read: 2_000,
            ..
        }
    ));
}

#[test]
fn fast_claude_records_cache_writes_and_rejects_unknown_tiers() {
    let (pricing, recorder) = setup("anthropic/claude-opus-5-5", ModelSpeed::Fast);
    let usage = UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(5, 10, 20, 30, 0));
    pricing.record(usage, Some("fast")).unwrap();
    assert!(pricing.record(usage, None).is_err());
    assert!(pricing.record(usage, Some("priority")).is_err());
    pricing
        .record(UsageEvidence::Missing(UnresolvedReason::Interrupted), None)
        .unwrap();
    let events = recorder.0.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].model, "claude-opus-5-5:fast");
    assert!(matches!(
        events[0].amount,
        UsageAmount::Tokens {
            cache_write: 30,
            ..
        }
    ));
}

/// Haiku 5.5's long tier is per request, so each call is its own row under the
/// bare price key; `ai_usage` picks the tier from that row's own tokens. Two
/// 60k steps are two base-rate rows, never one 120k row.
#[test]
fn haiku_5_5_records_each_call_under_its_bare_key() {
    assert!(ModelSpeed::has_per_call_pricing(
        "anthropic/claude-haiku-5-5"
    ));
    let (pricing, recorder) = setup("anthropic/claude-haiku-5-5", ModelSpeed::Standard);
    for (input, cached) in [(10_000, 50_000), (10_000, 50_000), (100_000, 50_000)] {
        pricing
            .record(
                UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(input, 10, cached, 0, 0)),
                None,
            )
            .unwrap();
    }
    let events = recorder.0.lock().unwrap();
    assert_eq!(
        events.iter().map(|e| e.model.as_str()).collect::<Vec<_>>(),
        ["claude-haiku-5-5", "claude-haiku-5-5", "claude-haiku-5-5"]
    );
    assert!(matches!(
        events[0].amount,
        UsageAmount::Tokens {
            input: 10_000,
            cache_read: 50_000,
            ..
        }
    ));
}

/// An `openrouter/` id is priced whole from the model catalog: the provider
/// segment is never stripped onto a direct price row, and no `:long` suffix is
/// added, since the catalog applies its own tier.
#[test]
fn openrouter_ids_record_whole() {
    let (pricing, recorder) = setup("openrouter/openai/gpt-6-astra", ModelSpeed::Standard);
    pricing
        .record(
            UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(300_000, 10, 0, 0, 0)),
            None,
        )
        .unwrap();
    let events = recorder.0.lock().unwrap();
    assert_eq!(events[0].model, "openrouter/openai/gpt-6-astra");
}

#[test]
fn priority_gpt_prices_either_reported_name_and_downgrades() {
    let (pricing, recorder) = setup("openai/gpt-6.1-sol", ModelSpeed::Priority);
    for (input, tier) in [
        (10, "priority"),
        (10, "fast"),
        (300_000, "priority"),
        (10, "default"),
    ] {
        pricing
            .record(
                UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(input, 10, 0, 0, 0)),
                Some(tier),
            )
            .unwrap();
    }
    let events = recorder.0.lock().unwrap();
    assert_eq!(
        events.iter().map(|e| e.model.as_str()).collect::<Vec<_>>(),
        [
            "gpt-6.1-sol:priority",
            "gpt-6.1-sol:priority",
            "gpt-6.1-sol:priority:long",
            "gpt-6.1-sol"
        ]
    );
    let body = serde_json::json!({ "service_tier": "priority" });
    let model = ProviderModel::new("openai", "gpt-6.1-sol").unwrap();
    assert!(pricing.matches(&model, &body));
}
