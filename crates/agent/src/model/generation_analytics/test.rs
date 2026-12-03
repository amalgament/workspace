use super::*;
use ai_usage::financial::TrustedTokenUsage;
use serde_json::json;

fn record() -> GenerationRecord {
    GenerationRecord {
        user: MacroUserIdStr::parse_from_str("macro|user-1@example.com").unwrap(),
        feature: AiFeature::AgentSession,
        label: None,
        agent_session_id: Some("0190f0c1-0000-7000-8000-000000000001".to_owned()),
        agent_turn_id: None,
        run_id: "0190f0c1-0000-7000-8000-000000000002".to_owned(),
        invocation_id: "0190f0c1-0000-7000-8000-000000000003".to_owned(),
        provider: "vercel".to_owned(),
        model: "anthropic/claude-sonnet-4.5".to_owned(),
        outcome: ProviderOutcome::Succeeded,
        usage: UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(100, 20, 300, 40, 5)),
        latency: Duration::from_millis(1500),
        http_status: Some(200),
        streamed: true,
        priced_cost_usd: Some(0.0123),
        gateway_cost_usd: Some(0.0120),
        funded: true,
        refusal: None,
    }
}

#[test]
fn a_successful_call_has_posthogs_llm_properties() {
    assert_eq!(
        Value::Object(record().properties()),
        json!({
            "$ai_provider": "vercel",
            "$ai_model": "anthropic/claude-sonnet-4.5",
            "$ai_trace_id": "0190f0c1-0000-7000-8000-000000000001",
            "$ai_span_id": "0190f0c1-0000-7000-8000-000000000003",
            "$ai_span_name": "agent_session",
            "$ai_latency": 1.5,
            "$ai_stream": true,
            "$ai_is_error": false,
            "$ai_http_status": 200,
            "$ai_input_tokens": 100,
            "$ai_output_tokens": 25,
            "$ai_reasoning_tokens": 5,
            "$ai_cache_read_input_tokens": 300,
            "$ai_cache_creation_input_tokens": 40,
            "usage_reported": true,
            "$ai_total_cost_usd": 0.0120,
            "cost_source": "gateway",
            "priced_cost_usd": 0.0123,
            "feature": "agent_session",
            "ai_feature": "agent_session",
            "agent_session_id": "0190f0c1-0000-7000-8000-000000000001",
            "provider_outcome": "succeeded",
            "funded": true,
        })
    );
}

/// Zero data retention: no event may carry content. These are every content
/// property PostHog's LLM analytics reads.
#[test]
fn no_content_property_is_ever_set() {
    const CONTENT: [&str; 7] = [
        "$ai_input",
        "$ai_output_choices",
        "$ai_output",
        "$ai_tools",
        "$ai_input_state",
        "$ai_output_state",
        "$ai_model_parameters",
    ];
    let mut failed = record();
    failed.outcome = ProviderOutcome::Failed;
    failed.http_status = Some(400);
    failed.usage = UsageEvidence::Missing(UnresolvedReason::UsageNotReported);
    let mut background = record();
    background.feature = AiFeature::ChatRename;
    background.agent_session_id = None;
    for record in [record(), failed, background] {
        let properties = record.properties();
        for key in CONTENT {
            assert!(!properties.contains_key(key), "{key} must never be sent");
        }
        // Only the fixed keys above; nothing that can hold free text.
        for key in properties.keys() {
            assert!(
                !key.contains("input") || key.ends_with("_tokens"),
                "unexpected content-like key {key}"
            );
            assert!(!key.contains("prompt") && !key.contains("argument"));
        }
    }
}

#[test]
fn a_failed_call_reports_a_fixed_error_class() {
    let mut failed = record();
    failed.outcome = ProviderOutcome::Failed;
    failed.http_status = Some(429);
    failed.usage = UsageEvidence::Missing(UnresolvedReason::UsageNotReported);
    let properties = failed.properties();
    assert_eq!(properties["$ai_is_error"], json!(true));
    assert_eq!(properties["$ai_error"], json!("http_429"));
    assert_eq!(properties["usage_reported"], json!(false));
    assert_eq!(properties["usage_missing_reason"], json!("not_reported"));
    assert!(!properties.contains_key("$ai_input_tokens"));

    let mut interrupted = record();
    interrupted.outcome = ProviderOutcome::Unknown;
    interrupted.http_status = None;
    assert_eq!(interrupted.properties()["$ai_error"], json!("interrupted"));
}

#[test]
fn feature_labels_name_the_coder_and_overhead_calls() {
    let mut coder = record();
    coder.label = Some(CODER_LABEL);
    assert_eq!(coder.feature_label(), "coder");
    assert_eq!(coder.properties()["ai_feature"], json!("agent_session"));

    let mut rename = record();
    rename.feature = AiFeature::ChatRename;
    assert_eq!(rename.feature_label(), "rename");

    let mut summary = record();
    summary.feature = AiFeature::AgentActivitySummary;
    assert_eq!(summary.feature_label(), "summary");
}

#[test]
fn without_a_session_the_trace_is_the_run_and_the_rate_prices_it() {
    let mut background = record();
    background.agent_session_id = None;
    background.gateway_cost_usd = None;
    let properties = background.properties();
    assert_eq!(
        properties["$ai_trace_id"],
        json!("0190f0c1-0000-7000-8000-000000000002")
    );
    assert_eq!(properties["$ai_total_cost_usd"], json!(0.0123));
    assert_eq!(properties["cost_source"], json!("rate"));
    assert!(!properties.contains_key("agent_session_id"));
}

/// An attempt metering refused unsent is a failed call: its fixed kind is the
/// error, it says it was not sent, and it carries no usage or cost.
#[test]
fn a_refused_attempt_is_a_failed_unsent_call() {
    let refused = GenerationRecord {
        outcome: ProviderOutcome::Failed,
        usage: UsageEvidence::Missing(UnresolvedReason::UsageNotReported),
        http_status: None,
        streamed: false,
        priced_cost_usd: None,
        gateway_cost_usd: None,
        refusal: Some("too_large"),
        ..record()
    };
    let properties = refused.properties();
    assert_eq!(properties["$ai_is_error"], json!(true));
    assert_eq!(properties["$ai_error"], json!("too_large"));
    assert_eq!(properties["sent"], json!(false));
    assert!(properties.get("$ai_total_cost_usd").is_none());
    assert!(!record().properties().contains_key("sent"));
}

/// A runtime's request through the metered proxy names the turn it served,
/// so credits per answer can be read per turn; a call without one says
/// nothing about it.
#[test]
fn a_named_turn_is_carried_and_an_unnamed_one_is_left_out() {
    let mut turn = record();
    turn.agent_turn_id = Some("0190f0c1-0000-7000-8000-000000000009".to_owned());
    assert_eq!(
        turn.properties()["agent_turn_id"],
        json!("0190f0c1-0000-7000-8000-000000000009")
    );
    assert!(!record().properties().contains_key("agent_turn_id"));
}
