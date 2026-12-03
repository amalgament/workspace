use super::*;

fn body(value: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(&value).unwrap()
}

#[test]
fn the_handshake_listing_and_tool_calls_pass() {
    for method in CUSTOM_SERVER_METHODS {
        let sent = allowed_custom_request(&body(
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": {}}),
        ))
        .unwrap_or_else(|error| panic!("{method}: {error}"));
        let value: serde_json::Value = serde_json::from_slice(&sent).unwrap();
        assert_eq!(value["method"], *method);
    }
}

/// Security review (custom MCP proxy, HIGH): only `tools/call` is gated, so
/// any other method would reach the server ungated. Each is refused before
/// it is sent, notifications and batches included.
#[test]
fn every_other_method_notification_response_and_batch_is_refused() {
    for method in [
        "resources/read",
        "resources/list",
        "prompts/get",
        "prompts/list",
        "completion/complete",
        "logging/setLevel",
        "sampling/createMessage",
        "notifications/roots/list_changed",
        "notifications/progress",
        "tools/call_", // near miss
    ] {
        let refused = allowed_custom_request(&body(
            serde_json::json!({"jsonrpc": "2.0", "id": 7, "method": method}),
        ));
        assert!(
            matches!(refused, Err(EgressError::Unroutable(_))),
            "{method}: {refused:?}"
        );
        // Without an id (a notification) too.
        assert!(
            allowed_custom_request(&body(
                serde_json::json!({"jsonrpc": "2.0", "method": method})
            ))
            .is_err(),
            "{method} as a notification"
        );
    }
    // A response to a request the server sent.
    assert!(
        allowed_custom_request(&body(
            serde_json::json!({"jsonrpc": "2.0", "id": 3, "result": {}})
        ))
        .is_err()
    );
    // A batch, even of allowed methods.
    assert!(
        allowed_custom_request(&body(serde_json::json!([
            {"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
            {"jsonrpc": "2.0", "id": 2, "method": "resources/read"},
        ])))
        .is_err()
    );
    assert!(allowed_custom_request(b"not json").is_err());
    assert!(allowed_custom_request(b"").is_err());
}
