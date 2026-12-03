use super::*;
use macro_user_id::user_id::MacroUserIdStr;
use scheduled_action::domain::event_trigger::EventName;
use serde_json::json;

fn run(trigger: RunTrigger, end: RunEnd) -> FinishedRoutineRun {
    FinishedRoutineRun {
        owner: MacroUserIdStr::parse_from_str("macro|owner@example.com").unwrap(),
        routine_id: uuid::Uuid::nil(),
        routine_name: "Morning brief".to_string(),
        parent_name: None,
        trigger,
        target: RunTarget::Agent,
        end,
        duration: chrono::Duration::milliseconds(1_500),
    }
}

#[test]
fn scheduled_runs_carry_ids_kinds_and_timing_only() {
    assert_eq!(
        serde_json::to_value(RunProperties::from(&run(
            RunTrigger::Scheduled,
            RunEnd::Succeeded
        )))
        .unwrap(),
        json!({
            "routine_id": uuid::Uuid::nil(),
            "trigger": "scheduled",
            "target": "agent",
            "outcome": "succeeded",
            "duration_ms": 1500,
        })
    );
}

#[test]
fn event_runs_name_the_event_that_fired_them() {
    let properties = RunProperties::from(&run(
        RunTrigger::Event(EventName::DocumentUpdated),
        RunEnd::AiLimitReached,
    ));
    assert_eq!(properties.trigger, "event");
    assert_eq!(properties.trigger_event, Some("document.updated"));
    assert_eq!(properties.outcome, "ai_limit_reached");
}

/// Asserts `event` is about `owner` by opaque id only, with nothing in it
/// that names them.
fn assert_opaque(event: &serde_json::Value, owner: &str) {
    let distinct_id = event["distinct_id"].as_str().unwrap();
    assert_eq!(
        distinct_id,
        analytics_client::opaque_distinct_id(owner),
        "the person is the web app's opaque id"
    );
    assert!(distinct_id.starts_with("u_") && distinct_id.len() == 34);
    let wire = event.to_string();
    assert!(!wire.contains("macro|"), "account id leaked: {wire}");
    assert!(!wire.contains('@'), "email leaked: {wire}");
}

#[tokio::test]
async fn a_finished_run_is_sent_on_the_server_path_as_its_opaque_owner() {
    use agent_harness_service::server_analytics::test::{Recorder, started, stop};

    let (recorder, sink) = Recorder::new();
    let (analytics, tasks, cancel) = started(sink);
    let mut finished = run(
        RunTrigger::Event(EventName::DocumentUpdated),
        RunEnd::Failed,
    );
    finished.parent_name = Some("Weekly digest for owner@example.com".to_string());

    RoutineAnalytics(analytics).run_finished(finished);
    stop(tasks, cancel).await;

    let events = recorder.events();
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event["event"], json!("routine_run_finished"));
    assert_opaque(event, "macro|owner@example.com");
    let properties = &event["properties"];
    assert_eq!(properties["routine_id"], json!(uuid::Uuid::nil()));
    assert_eq!(properties["trigger"], json!("event"));
    assert_eq!(properties["trigger_event"], json!("document.updated"));
    assert_eq!(properties["target"], json!("agent"));
    assert_eq!(properties["outcome"], json!("failed"));
    assert_eq!(properties["duration_ms"], json!(1500));
    assert!(properties["$groups"]["team"].is_string());
    let wire = event.to_string();
    assert!(!wire.contains("Morning brief") && !wire.contains("Weekly digest"));
}
