use super::*;
use crate::server_analytics::test::{Recorder, started, stop, user};
use agent::{TurnFailureReason, TurnOutcome};
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn a_failed_turn_becomes_one_event_with_its_reason_and_no_content() {
    let (recorder, sink) = Recorder::new();
    let (analytics, tasks, cancel) = started(sink);

    PostHogTurns(analytics).observe(TurnRecord {
        user: user(),
        feature: "agent_session",
        model: "anthropic/claude-sonnet-5.5".to_owned(),
        outcome: TurnOutcome::Failed,
        failure_reason: Some(TurnFailureReason::ModelUnsupported),
        steps_done: false,
        duration: Duration::from_millis(420),
    });
    stop(tasks, cancel).await;

    let events = recorder.events();
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event["event"], json!("ai_turn_finished"));
    let properties = &event["properties"];
    assert_eq!(properties["model"], json!("anthropic/claude-sonnet-5.5"));
    assert_eq!(properties["outcome"], json!("failed"));
    assert_eq!(properties["failure_reason"], json!("model_unsupported"));
    assert_eq!(properties["steps_done"], json!(false));
    assert_eq!(properties["duration_ms"], json!(420));
    assert!(properties["$groups"]["team"].is_string());
    assert!(!event.to_string().contains("example.com"));
}

/// A session's turn, from any runtime, becomes the same event: a refusal by
/// its fixed reason with none of its text, a dropped connection as
/// `disconnected`, a stop as a cancellation.
#[tokio::test]
async fn session_turns_become_events_with_fixed_reasons_and_no_text() {
    let (recorder, sink) = Recorder::new();
    let (analytics, tasks, cancel) = started(sink);
    let turns = PostHogTurns(analytics);
    let session_turn = |end| SessionTurnRecord {
        user: user(),
        model: "opencode/kimi-k2".to_owned(),
        end,
        steps_done: true,
        duration: Duration::from_millis(1500),
    };

    turns.observe(turn_record(session_turn(SessionTurnEnd::Refused {
        message: "Payer prompt-secret ran out".to_owned(),
        data: Some(json!({ "code": "ai_allowance_exhausted", "detail": "prompt-secret" })),
    })));
    turns.observe(turn_record(session_turn(SessionTurnEnd::Refused {
        message: "provider error: invalid status code 529 prompt-secret".to_owned(),
        data: None,
    })));
    turns.observe(turn_record(session_turn(SessionTurnEnd::Disconnected)));
    turns.observe(turn_record(session_turn(SessionTurnEnd::Cancelled)));
    turns.observe(turn_record(session_turn(SessionTurnEnd::Succeeded)));
    stop(tasks, cancel).await;

    let events = recorder.events();
    let outcomes: Vec<_> = events
        .iter()
        .map(|event| {
            let properties = &event["properties"];
            assert_eq!(event["event"], json!("ai_turn_finished"));
            assert_eq!(properties["feature"], json!("agent_session"));
            assert_eq!(properties["model"], json!("opencode/kimi-k2"));
            assert_eq!(properties["steps_done"], json!(true));
            assert_eq!(properties["duration_ms"], json!(1500));
            assert!(properties["$groups"]["team"].is_string());
            (
                properties["outcome"].clone(),
                properties.get("failure_reason").cloned(),
            )
        })
        .collect();
    assert_eq!(
        outcomes,
        [
            (json!("failed"), Some(json!("no_credit"))),
            (json!("failed"), Some(json!("provider_error"))),
            (json!("failed"), Some(json!("disconnected"))),
            (json!("cancelled"), None),
            (json!("succeeded"), None),
        ]
    );
    let sent = serde_json::to_string(&events).unwrap();
    assert!(!sent.contains("prompt-secret"));
    assert!(!sent.contains("example.com"));
}
