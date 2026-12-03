use super::*;
use crate::server_analytics::test::{Recorder, started, stop};

fn event<'a>(target: &'a str, line: u32, message: &'a str) -> ErrorEvent<'a> {
    ErrorEvent {
        target,
        file: Some("services/agent_harness_service/src/lib.rs"),
        line: Some(line),
        message: Some(message),
        alert: None,
    }
}

#[test]
fn only_harness_and_agent_targets_are_reported() {
    assert!(reported_target("agent_harness_service"));
    assert!(reported_target("agent_harness_service::public_mcp"));
    assert!(reported_target("agent::model::metering"));
    assert!(reported_target("agent_session::domain"));
    assert!(!reported_target("agentx::y"));
    assert!(!reported_target("sqlx::query"));
    assert!(!reported_target("document_storage_service"));
}

#[test]
fn messages_lose_email_shaped_words_and_are_cut_short() {
    assert_eq!(
        scrub("no team for someone@example.com today"),
        "no team for [email] today"
    );
    assert_eq!(scrub(&"x".repeat(500)).chars().count(), 200);
}

#[test]
fn the_exception_has_posthogs_shape_and_a_stable_fingerprint() {
    let properties = exception_properties(&ErrorEvent {
        alert: Some("ai_prompt_over_recorded_window"),
        ..event("agent::model::metering", 42, "over the window")
    });
    assert_eq!(
        Value::Object(properties),
        json!({
            "$exception_list": [{
                "type": "ai_prompt_over_recorded_window",
                "value": "over the window",
                "mechanism": { "handled": true, "synthetic": false, "type": "tracing" },
                "stacktrace": {
                    "type": "raw",
                    "frames": [{
                        "platform": "custom",
                        "lang": "rust",
                        "filename": "services/agent_harness_service/src/lib.rs",
                        "lineno": 42,
                        "function": "agent::model::metering",
                        "in_app": true,
                        "resolved": true,
                    }],
                },
            }],
            "$exception_level": "error",
            "$exception_fingerprint": "services/agent_harness_service/src/lib.rs:42",
            "service": "agent_harness_service",
            "target": "agent::model::metering",
            "alert": "ai_prompt_over_recorded_window",
        })
    );
}

#[tokio::test]
async fn each_call_site_reports_once_a_minute_and_the_process_is_capped() {
    let (recorder, sink) = Recorder::new();
    let (analytics, tasks, cancel) = started(sink);
    let reporter = ExceptionReporter::new(analytics);
    let now = Instant::now();

    // The same site twice within a minute, then again after it.
    reporter.report(&event("agent_harness_service", 1, "a"), now);
    reporter.report(&event("agent_harness_service", 1, "a"), now);
    reporter.report(
        &event("agent_harness_service", 1, "a"),
        now + Duration::from_secs(61),
    );
    // Not a reported target.
    reporter.report(&event("sqlx::query", 2, "b"), now);
    // Many sites in one minute: capped.
    let later = now + Duration::from_secs(200);
    for line in 100..200 {
        reporter.report(&event("agent_harness_service", line, "c"), later);
    }
    stop(tasks, cancel).await;

    let events = recorder.events();
    assert_eq!(events.len(), 2 + MAX_PER_MINUTE as usize);
    assert!(
        events
            .iter()
            .all(|event| event["event"] == json!("$exception"))
    );
    assert_eq!(
        events[0]["distinct_id"],
        json!("server:agent_harness_service")
    );
    assert_eq!(
        events[0]["properties"]["$process_person_profile"],
        json!(false)
    );
}
