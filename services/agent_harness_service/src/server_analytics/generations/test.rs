use super::*;
use crate::server_analytics::test::{Recorder, started, stop, user};
use ai_usage::AiFeature;
use ai_usage::financial::{ProviderOutcome, TrustedTokenUsage, UsageEvidence};
use serde_json::json;
use std::time::Duration;

fn record() -> GenerationRecord {
    GenerationRecord {
        user: user(),
        feature: AiFeature::AgentSession,
        label: Some("coder"),
        agent_session_id: Some("0190f0c1-0000-7000-8000-000000000001".to_owned()),
        agent_turn_id: None,
        run_id: "0190f0c1-0000-7000-8000-000000000002".to_owned(),
        invocation_id: "0190f0c1-0000-7000-8000-000000000003".to_owned(),
        provider: "vercel".to_owned(),
        model: "anthropic/claude-sonnet-4.5".to_owned(),
        outcome: ProviderOutcome::Succeeded,
        usage: UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(10, 2, 30, 4, 0)),
        latency: Duration::from_millis(800),
        http_status: Some(200),
        streamed: true,
        priced_cost_usd: Some(0.01),
        gateway_cost_usd: None,
        funded: true,
        refusal: None,
    }
}

#[tokio::test]
async fn a_finished_attempt_becomes_one_ai_generation_without_content() {
    let (recorder, sink) = Recorder::new();
    let (analytics, tasks, cancel) = started(sink);

    PostHogGenerations(analytics).observe(record());
    stop(tasks, cancel).await;

    let events = recorder.events();
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event["event"], json!("$ai_generation"));
    let properties = &event["properties"];
    assert_eq!(
        properties["$ai_model"],
        json!("anthropic/claude-sonnet-4.5")
    );
    assert_eq!(properties["$ai_input_tokens"], json!(10));
    assert_eq!(properties["$ai_output_tokens"], json!(2));
    assert_eq!(
        properties["$ai_trace_id"],
        json!("0190f0c1-0000-7000-8000-000000000001")
    );
    assert_eq!(properties["feature"], json!("coder"));
    assert!(properties["$groups"]["team"].is_string());
    for key in ["$ai_input", "$ai_output_choices", "$ai_output", "$ai_tools"] {
        assert!(properties.get(key).is_none(), "{key} must never be sent");
    }
    assert!(!event.to_string().contains("example.com"));
}
