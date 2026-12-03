use super::*;
use serde_json::json;

use crate::server_analytics::{
    ServerAnalytics,
    test::{Recorder, started, stop},
};

#[test]
fn pipedream_apps_are_identified_by_their_slug() {
    assert_eq!(
        serde_json::to_value(IntegrationEvent::pipedream("google_drive")).unwrap(),
        json!({ "provider": "google_drive", "connection_type": "pipedream" })
    );
}

#[test]
fn mcp_servers_are_identified_by_host_without_path_or_query() {
    assert_eq!(
        serde_json::to_value(IntegrationEvent::mcp_server(
            "https://mcp.example.com/sse/abc123?token=secret"
        ))
        .unwrap(),
        json!({ "provider": "mcp.example.com", "connection_type": "mcp_server" })
    );
}

#[test]
fn unparseable_mcp_server_urls_are_recorded_as_unknown() {
    assert_eq!(
        serde_json::to_value(IntegrationEvent::mcp_server("not a url")).unwrap(),
        json!({ "provider": "unknown", "connection_type": "mcp_server" })
    );
}

fn mcp_server_record(
    credentials: Option<mcp_client::domain::models::StoredCredentials>,
) -> McpServerRecord {
    McpServerRecord {
        user_id: MacroUserIdStr::parse_from_str("macro|user-1@example.com").unwrap(),
        url: "https://mcp.linear.app/mcp".to_owned(),
        server_name: "Linear".to_owned(),
        credentials,
        enabled: true,
    }
}

#[test]
fn removing_an_authenticated_mcp_server_is_a_disconnect() {
    let credentials = mcp_client::domain::models::StoredCredentials::new(
        "client".to_owned(),
        None,
        Vec::new(),
        None,
    );

    assert_eq!(
        IntegrationEvent::removed_mcp_server(&mcp_server_record(Some(credentials))),
        Some(IntegrationEvent::mcp_server("https://mcp.linear.app/mcp"))
    );
}

#[test]
fn removing_a_server_that_never_finished_oauth_is_not_a_disconnect() {
    assert_eq!(
        IntegrationEvent::removed_mcp_server(&mcp_server_record(None)),
        None
    );
}

const ACCOUNT: &str = "macro|user-1@example.com";

/// Asserts `event` is about `ACCOUNT` by opaque id only, with nothing in it
/// that names them.
fn assert_opaque(event: &serde_json::Value) {
    let distinct_id = event["distinct_id"].as_str().unwrap();
    assert_eq!(distinct_id, analytics_client::opaque_distinct_id(ACCOUNT));
    assert!(distinct_id.starts_with("u_") && distinct_id.len() == 34);
    let wire = event.to_string();
    assert!(!wire.contains("macro|"), "account id leaked: {wire}");
    assert!(!wire.contains('@'), "email leaked: {wire}");
}

#[tokio::test]
async fn connects_and_disconnects_are_sent_on_the_server_path_as_the_opaque_person() {
    let (recorder, sink) = Recorder::new();
    let (analytics, tasks, cancel) = started(sink);
    let integrations = IntegrationAnalytics::new(analytics);
    let user = MacroUserIdStr::parse_from_str(ACCOUNT).unwrap();

    integrations.record(
        user.clone(),
        IntegrationChange::Connected,
        IntegrationEvent::pipedream("linear"),
    );
    integrations.record(
        user,
        IntegrationChange::Disconnected,
        IntegrationEvent::mcp_server("https://owner%40example.com:pw@mcp.notion.com/mcp?token=x"),
    );
    stop(tasks, cancel).await;

    let events = recorder.events();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["event"], json!("integration_connected"));
    assert_eq!(events[0]["properties"]["provider"], json!("linear"));
    assert_eq!(
        events[0]["properties"]["connection_type"],
        json!("pipedream")
    );
    assert_eq!(events[1]["event"], json!("integration_disconnected"));
    assert_eq!(events[1]["properties"]["provider"], json!("mcp.notion.com"));
    assert_eq!(
        events[1]["properties"]["connection_type"],
        json!("mcp_server")
    );
    for event in &events {
        assert_opaque(event);
        assert!(event["properties"]["$groups"]["team"].is_string());
    }
}

#[test]
fn an_email_shaped_provider_is_never_sent() {
    assert_eq!(
        serde_json::to_value(IntegrationEvent::pipedream("someone@example.com")).unwrap(),
        json!({ "provider": "[email]", "connection_type": "pipedream" })
    );
}

#[test]
fn the_capture_key_alone_turns_these_events_on_and_flags_stay_off() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let _guard = runtime.enter();
    let db = sqlx::PgPool::connect_lazy("postgres://localhost/unused").unwrap();
    let analytics = ServerAnalytics::from_capture_key(
        Some("phc_capture_only"),
        None,
        macro_env::Environment::Production,
        db,
        &tokio_util::task::TaskTracker::new(),
        tokio_util::sync::CancellationToken::new(),
    );

    assert!(IntegrationAnalytics::new(analytics).analytics.is_enabled());
    // Flags (and the old product analytics) come only from POSTHOG_API_KEY,
    // which the test environment never sets: nothing above read or needed it.
    assert!(
        crate::cognition::config::PosthogApiKey::new()
            .and_then(|key| key.value().map(str::to_owned))
            .is_none()
    );
}
