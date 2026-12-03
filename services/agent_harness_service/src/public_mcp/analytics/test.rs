use super::*;
use crate::server_analytics::test::{Recorder, started, stop, user};
use serde_json::json;

fn request_parts(
    headers: &[(&str, &str)],
    auth_method: Option<McpAuthMethod>,
    caller: Option<ToolCaller>,
) -> http::request::Parts {
    let mut builder = http::Request::builder().uri("/mcp").method("POST");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let (mut parts, ()) = builder.body(()).unwrap().into_parts();
    if let Some(auth_method) = auth_method {
        parts.extensions.insert(auth_method);
    }
    if let Some(caller) = caller {
        parts.extensions.insert(caller);
    }
    parts
}

fn properties(event: &McpAnalyticsEvent, client: &McpClientSignals) -> Value {
    Value::Object(EventProperties::new(event, client).into_map())
}

fn oauth_client(name: &str) -> Option<ToolCaller> {
    Some(ToolCaller::McpClient {
        name: Some(name.to_owned()),
    })
}

#[test]
fn client_signals_read_headers_auth_method_and_caller() {
    let parts = request_parts(
        &[
            ("user-agent", "claude-code/2.1.0 (cli)"),
            ("x-anthropic-client", "ClaudeCode"),
            ("mcp-protocol-version", "2025-06-18"),
        ],
        Some(McpAuthMethod::ApiKey),
        Some(ToolCaller::ApiKey),
    );

    let signals = McpClientSignals::from_request_parts(Some(&parts));

    assert_eq!(
        serde_json::to_value(&signals).unwrap(),
        json!({
            "$mcp_client_user_agent": "claude-code/2.1.0 (cli)",
            "$mcp_vendor_client": "ClaudeCode",
            "$mcp_protocol_version": "2025-06-18",
            "$mcp_auth_method": "api_key",
            "mcp_caller": "api_key",
        })
    );
}

#[test]
fn client_signals_truncate_long_headers_and_skip_blank_ones() {
    let long_agent = "a".repeat(1000);
    let parts = request_parts(
        &[
            ("user-agent", long_agent.as_str()),
            ("x-anthropic-client", "  "),
        ],
        None,
        None,
    );

    let signals = McpClientSignals::from_request_parts(Some(&parts));

    assert_eq!(
        serde_json::to_value(&signals).unwrap(),
        json!({ "$mcp_client_user_agent": "a".repeat(256) })
    );
}

#[test]
fn client_signals_are_empty_without_request_parts() {
    assert_eq!(
        McpClientSignals::from_request_parts(None),
        McpClientSignals::default()
    );
}

#[test]
fn successful_tool_call_records_name_timing_and_client_only() {
    let client = McpClientSignals::from_request_parts(Some(&request_parts(
        &[("user-agent", "openai-mcp/1.0.0")],
        Some(McpAuthMethod::OAuth),
        oauth_client("Claude Code"),
    )));
    let event = McpAnalyticsEvent::ToolCall {
        tool_name: "ContentSearch".to_owned(),
        outcome: ToolCallOutcome::Success,
        duration: Duration::from_millis(1234),
    };

    assert_eq!(
        properties(&event, &client),
        json!({
            "$mcp_client_name": "Claude Code",
            "$mcp_tool_name": "ContentSearch",
            "$mcp_is_error": false,
            "$mcp_duration_ms": 1234,
            "$mcp_client_user_agent": "openai-mcp/1.0.0",
            "$mcp_auth_method": "oauth",
            "mcp_caller": "oauth_client",
            "$mcp_server_name": "macro-tools",
            "$mcp_server_version": env!("CARGO_PKG_VERSION"),
        })
    );
}

#[test]
fn failed_tool_calls_carry_fixed_error_buckets() {
    for (outcome, error_type, error_class, refusal) in [
        (
            ToolCallOutcome::InvalidRequest,
            Some("validation"),
            "invalid_request",
            None,
        ),
        (ToolCallOutcome::ToolError, None, "tool_error", None),
        (
            ToolCallOutcome::Refused(agent_actions::NO_CREDIT),
            Some("refused"),
            "refused",
            Some("no_credit"),
        ),
        (
            ToolCallOutcome::Refused(agent_actions::RATE_LIMITED),
            Some("refused"),
            "refused",
            Some("rate_limited"),
        ),
    ] {
        let event = McpAnalyticsEvent::ToolCall {
            tool_name: "EditDocument".to_owned(),
            outcome,
            duration: Duration::from_millis(5),
        };

        let value = properties(&event, &McpClientSignals::default());

        assert_eq!(value["$mcp_is_error"], json!(true));
        assert_eq!(
            value.get("$mcp_error_type"),
            error_type.map(|t| json!(t)).as_ref()
        );
        assert_eq!(value["mcp_error_class"], json!(error_class));
        assert_eq!(
            value.get("mcp_refusal_reason"),
            refusal.map(|r| json!(r)).as_ref()
        );
        // Never the refusal's text: only its fixed reason.
        assert!(!value.to_string().contains("credits"));
    }
}

#[test]
fn an_unknown_refusal_text_is_other() {
    assert_eq!(refusal_reason("something new"), "other");
}

#[test]
fn initialize_records_client_info_and_negotiated_protocol_version() {
    let client = McpClientSignals::from_request_parts(Some(&request_parts(
        &[
            ("user-agent", "Claude-User"),
            ("mcp-protocol-version", "2024-11-05"),
        ],
        Some(McpAuthMethod::OAuth),
        oauth_client("registered name"),
    )));
    let event = McpAnalyticsEvent::Initialize {
        client_name: "claude-ai".to_owned(),
        client_version: "0.1.0".to_owned(),
        protocol_version: "2025-06-18".to_owned(),
    };

    assert_eq!(
        properties(&event, &client),
        json!({
            "$mcp_client_name": "claude-ai",
            "$mcp_client_version": "0.1.0",
            "$mcp_protocol_version": "2025-06-18",
            "$mcp_client_user_agent": "Claude-User",
            "$mcp_auth_method": "oauth",
            "mcp_caller": "oauth_client",
            "$mcp_server_name": "macro-tools",
            "$mcp_server_version": env!("CARGO_PKG_VERSION"),
        })
    );
}

#[test]
fn tools_list_records_the_count() {
    let event = McpAnalyticsEvent::ToolsList { tool_count: 3 };
    let value = properties(&event, &McpClientSignals::default());
    assert_eq!(value["$mcp_tool_count"], json!(3));
}

#[tokio::test]
async fn events_are_sent_as_the_person_with_their_team() {
    let (recorder, sink) = Recorder::new();
    let (analytics, tasks, cancel) = started(sink);
    let mcp = McpAnalytics::new(analytics);

    mcp.record(
        user(),
        McpClientSignals::default(),
        McpAnalyticsEvent::ToolsList { tool_count: 2 },
    );
    mcp.record_auth_failure(AuthFailure::InvalidToken, Some("curl/8"));
    stop(tasks, cancel).await;

    let events = recorder.events();
    assert_eq!(events[0]["event"], json!("$mcp_tools_list"));
    assert!(events[0]["distinct_id"].as_str().unwrap().starts_with("u_"));
    assert!(events[0]["properties"]["$groups"]["team"].is_string());
    assert_eq!(events[1]["event"], json!("$mcp_auth_failed"));
    assert_eq!(events[1]["distinct_id"], json!("mcp:anonymous"));
    assert_eq!(
        events[1]["properties"]["$mcp_auth_failure_reason"],
        json!("invalid_token")
    );
}

#[test]
fn auth_failures_are_classified_from_the_response() {
    let response = |status: http::StatusCode, challenge: Option<&str>| {
        let mut response = axum::response::Response::new(axum::body::Body::empty());
        *response.status_mut() = status;
        if let Some(challenge) = challenge {
            response.headers_mut().insert(
                http::header::WWW_AUTHENTICATE,
                http::HeaderValue::from_str(challenge).unwrap(),
            );
        }
        response
    };
    assert_eq!(
        auth_failure(&response(
            http::StatusCode::UNAUTHORIZED,
            Some(r#"Bearer resource_metadata="x""#)
        )),
        Some(AuthFailure::MissingToken)
    );
    assert_eq!(
        auth_failure(&response(
            http::StatusCode::UNAUTHORIZED,
            Some(r#"Bearer error="invalid_token", resource_metadata="x""#)
        )),
        Some(AuthFailure::InvalidToken)
    );
    assert_eq!(
        auth_failure(&response(http::StatusCode::FORBIDDEN, None)),
        Some(AuthFailure::Forbidden)
    );
    assert_eq!(auth_failure(&response(http::StatusCode::OK, None)), None);

    assert!(is_transport_path("/mcp"));
    assert!(!is_transport_path("/.well-known/oauth-protected-resource"));
    assert!(!is_transport_path("/oauth/callback"));
    assert!(!is_transport_path("/token"));
}
