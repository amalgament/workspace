//! What a sandbox may send a custom MCP server: the handshake, listing and
//! tool calls, one JSON-RPC message at a time, and nothing else.
//!
//! A custom server is one a person added by URL, so the proxy knows nothing
//! about what its other methods do. Only `tools/call` passes the approval,
//! do-not-contact and share gates; any other method that reached the server
//! would do so ungated (`resources/read`, `prompts/get`, `completion/*`, a
//! notification the server acts on, or a JSON-RPC response to a request the
//! server sent). So the methods are allowlisted, and everything else,
//! notifications and batches included, is refused before it is sent.

#[cfg(test)]
mod test;

use crate::domain::error::EgressError;
use crate::domain::model::TOOLS_CALL_METHOD;

/// Methods a custom server is sent. `tools/call` is gated downstream; the
/// rest run nothing. `notifications/cancelled` stays so an agent giving up
/// on a held call withdraws its approval card (the proxy reads it before it
/// is forwarded); it only stops a request the agent itself sent.
pub(crate) const CUSTOM_SERVER_METHODS: &[&str] = &[
    "initialize",
    "notifications/initialized",
    "ping",
    "tools/list",
    TOOLS_CALL_METHOD,
    "notifications/cancelled",
];

/// The body to send a custom server for `bytes`: the single JSON-RPC
/// message as read here (so a duplicate key cannot be judged one way and
/// run another), or a refusal when it is a batch, not JSON-RPC, or a method
/// outside [`CUSTOM_SERVER_METHODS`].
pub(crate) fn allowed_custom_request(bytes: &[u8]) -> Result<bytes::Bytes, EgressError> {
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| {
        EgressError::Unroutable("a custom server takes one JSON-RPC request at a time".into())
    })?;
    let Some(object) = value.as_object() else {
        return Err(EgressError::Unroutable(
            "a custom server takes one JSON-RPC request at a time".into(),
        ));
    };
    let method = object.get("method").and_then(serde_json::Value::as_str);
    match method {
        Some(method) if CUSTOM_SERVER_METHODS.contains(&method) => {}
        Some(method) => {
            return Err(EgressError::Unroutable(format!(
                "{} is not sent to a custom server; only tool listing and tool calls are",
                method.chars().take(64).collect::<String>()
            )));
        }
        None => {
            return Err(EgressError::Unroutable(
                "a custom server is sent requests only, never responses".into(),
            ));
        }
    }
    serde_json::to_vec(&value)
        .map(bytes::Bytes::from)
        .map_err(|error| EgressError::Internal(rootcause::report!(error).into()))
}
