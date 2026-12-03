//! Calls to a custom MCP server a teammate shared.
//!
//! Unlike a person's own server, nothing here is forwarded as bytes. The
//! proxy answers the handshake itself, lists tools and calls them through
//! the actor transport, and lets a call through only after the share gate
//! (`mcp_client`'s `authorize_server_use`, behind [`SharedServers`]) allowed
//! it and recorded it. The server owner's token is stamped inside the
//! transport and never reaches the sandbox; only the server's answers do.
//!
//! Fails closed: one JSON-RPC object at a time, a short list of methods,
//! and no share means no call.

use super::*;
use crate::domain::model::{SessionGrant, SharedMcpServerKey, tool_result_response};
use crate::domain::ports::{SharedCallRequest, SharedServers};
use agent_session::domain::model::TurnPrompter;
use ai_toolset::actor::{ToolActor, add_actor_schema};
use serde_json::{Value, json};

#[cfg(test)]
mod test;

/// Told to the agent when shared servers are not wired into this proxy.
const SHARED_UNAVAILABLE: &str = "Shared servers are not available here.";
/// Told to the agent when the server is no longer shared with the person.
const NOT_SHARED: &str = "This server is no longer shared with you.";
/// The name the proxy answers the handshake under.
const SHARED_SERVER_NAME: &str = "shared-mcp-server";
/// The protocol version answered when the client names none.
const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";

fn json_response(status: http::StatusCode, body: &Value) -> Result<ProxyResponse, EgressError> {
    let bytes = serde_json::to_vec(body)
        .map_err(|error| EgressError::Internal(rootcause::report!(error).into()))?;
    let mut response = ProxyResponse::new(full_body(bytes.into()));
    *response.status_mut() = status;
    response.headers_mut().insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/json"),
    );
    Ok(response)
}

fn result_response(id: &Value, result: Value) -> Result<ProxyResponse, EgressError> {
    json_response(
        http::StatusCode::OK,
        &json!({"jsonrpc": "2.0", "id": id, "result": result}),
    )
}

fn empty_response(status: http::StatusCode) -> ProxyResponse {
    let mut response = ProxyResponse::new(full_body(bytes::Bytes::new()));
    *response.status_mut() = status;
    response
}

/// Whether the server marks `tool` read-only in `listing` (a `tools/list`
/// result). A tool it does not list, or lists unreadably, counts as a write.
fn read_only_in(listing: &Value, tool: &str) -> bool {
    listing["tools"]
        .as_array()
        .and_then(|tools| tools.iter().find(|listed| listed["name"] == tool))
        .and_then(|listed| serde_json::from_value::<rmcp::model::Tool>(listed.clone()).ok())
        .is_some_and(|listed| mcp_client::domain::service::sharing::marked_read_only(&listed))
}

impl<Sessions, Credentials, Tokens, Forward, Approvals>
    EgressServiceImpl<Sessions, Credentials, Tokens, Forward, Approvals>
where
    Sessions: SessionAuthority,
    Credentials: McpCredentials,
    Tokens: GithubTokens,
    Forward: Forwarder + 'static,
    Approvals: OwnerApprovals,
{
    /// One request to the shared server `key` names.
    #[tracing::instrument(skip_all, err, fields(%key))]
    pub(super) async fn shared_exchange(
        &self,
        token: &SessionToken,
        key: &SharedMcpServerKey,
        request: ProxyRequest,
    ) -> Result<ProxyResponse, EgressError> {
        // Authorized first, so an unverified token learns nothing.
        let grant = self.sessions.authorize(token).await?;
        if *request.method() != Method::POST {
            // No event stream and no upstream session to end: the proxy
            // answers every request itself.
            return Ok(empty_response(http::StatusCode::METHOD_NOT_ALLOWED));
        }
        let (_, bytes) = read_mcp_body(request).await?;
        let value: Option<Value> = serde_json::from_slice(&bytes).ok();
        let Some(object) = value.as_ref().and_then(Value::as_object) else {
            return Err(EgressError::Unroutable(
                "a shared server takes one JSON-RPC request at a time".into(),
            ));
        };
        let id = object.get("id").cloned().unwrap_or(Value::Null);
        let Some(method) = object.get("method").and_then(Value::as_str) else {
            // A response to a request the server never got to make.
            return Ok(empty_response(http::StatusCode::ACCEPTED));
        };
        if method.starts_with("notifications/") {
            return Ok(empty_response(http::StatusCode::ACCEPTED));
        }
        let (Some(shared), Some(transport)) = (&self.shared_servers, &self.actor_mcp) else {
            return Ok(tool_result_response(id, SHARED_UNAVAILABLE.to_owned()));
        };
        match method {
            "initialize" => result_response(
                &id,
                json!({
                    "protocolVersion": object
                        .get("params")
                        .and_then(|params| params.get("protocolVersion"))
                        .and_then(Value::as_str)
                        .unwrap_or(DEFAULT_PROTOCOL_VERSION),
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": SHARED_SERVER_NAME, "version": "1"},
                }),
            ),
            "ping" => result_response(&id, json!({})),
            "tools/list" => {
                // The session owner's catalog, like every other server.
                let Some(upstream) = shared.listing(&grant.owner, key).await? else {
                    return result_response(&id, json!({"tools": []}));
                };
                let mut result = transport
                    .exchange(
                        grant.session,
                        grant.owner.clone(),
                        upstream,
                        json!({"method": "tools/list"}),
                    )
                    .await?;
                if let Some(tools) = result["tools"].as_array_mut() {
                    tools.retain(|tool| {
                        !tool["inputSchema"]["properties"]
                            .as_object()
                            .is_some_and(|properties| {
                                properties.contains_key(ai_toolset::actor::ACTING_AS)
                            })
                    });
                    for tool in tools {
                        if let Some(schema) = tool["inputSchema"].as_object_mut() {
                            add_actor_schema(schema);
                        }
                    }
                }
                result_response(&id, result)
            }
            TOOLS_CALL_METHOD => {
                let Some(value) = value.clone() else {
                    return Err(EgressError::Unroutable(
                        "a shared server takes JSON-RPC requests".into(),
                    ));
                };
                self.shared_call(token, &grant, key, shared, transport.as_ref(), value)
                    .await
            }
            _ => json_response(
                http::StatusCode::OK,
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {"code": -32601, "message": "a shared server takes only tool calls and the MCP handshake"},
                }),
            ),
        }
    }

    /// One `tools/call`: actor, gate, send, record.
    async fn shared_call(
        &self,
        token: &SessionToken,
        grant: &SessionGrant,
        key: &SharedMcpServerKey,
        shared: &Arc<dyn SharedServers>,
        transport: &dyn crate::domain::ports::ActorMcpTransport,
        mut request: Value,
    ) -> Result<ProxyResponse, EgressError> {
        let id = request["id"].clone();
        if id.is_null() {
            return Err(EgressError::Unroutable(
                "a tool call to a shared server needs an id and a tool name".into(),
            ));
        }
        let Some(tool) = request["params"]["name"].as_str().map(str::to_owned) else {
            return Err(EgressError::Unroutable(
                "a tool call to a shared server needs an id and a tool name".into(),
            ));
        };
        let (actor, arguments) = match ToolActor::take(&request["params"]["arguments"]) {
            Ok(selection) => selection,
            Err(error) => return Ok(tool_result_response(id, error.to_string())),
        };
        request["params"]["arguments"] = arguments;
        let requester = grant.prompter.as_ref().and_then(TurnPrompter::acting_user);
        let principal = match actor.resolve(&grant.owner, requester) {
            Ok(user) => user.clone(),
            Err(error) => return Ok(tool_result_response(id, error.to_string())),
        };
        // A share is used only by the person who prompted the turn. With
        // nobody there, or with someone else there, the gate hears it is
        // not attended, refuses, and records the refusal.
        let present = requester == Some(&principal);
        tracing::info!(session = %grant.session, ?actor, present, "resolved shared MCP actor");

        // Do-not-contact, as for a person's own custom server.
        if let Some(check) = &self.send_check
            && let Err(text) = check
                .check(
                    &principal,
                    &format!("custom:{tool}"),
                    &request["params"]["arguments"],
                )
                .await
        {
            return Ok(tool_result_response(id, text));
        }

        // What the server says about the tool, asked of the server itself
        // on this call: a view-only share relies on it.
        let Some(listing) = shared.listing(&principal, key).await? else {
            return Ok(tool_result_response(id, NOT_SHARED.to_owned()));
        };
        let read_only = match transport
            .exchange(
                grant.session,
                principal.clone(),
                listing,
                json!({"method": "tools/list"}),
            )
            .await
        {
            Ok(tools) => read_only_in(&tools, &tool),
            Err(error) => {
                tracing::warn!(?error, "could not list a shared server's tools");
                false
            }
        };

        let call = match shared
            .authorize(SharedCallRequest {
                session: grant.session,
                principal: &principal,
                key,
                tool: &tool,
                read_only,
                present,
            })
            .await?
        {
            Ok(call) => call,
            Err(text) => return Ok(tool_result_response(id, text)),
        };

        // Then the approval gate a person's own custom server passes, only
        // for a call the share allows, so nobody approves one it refuses.
        // When the person using the share is the session owner, every call
        // waits for their card: a shared server's tools are outward. A call for the
        // person who prompted somebody else's session uses that person's own
        // share, so it is not the owner's to approve.
        if principal == grant.owner && requester == Some(&grant.owner) {
            let slug = format!("shared-{key}");
            let arguments = request["params"]["arguments"].clone();
            let ask_first = self.owner_asks_first(grant, &slug, &tool, &arguments).await;
            if let Some(prompter) = grant
                .approval_prompter(&slug, &tool, &arguments, ask_first)
                .cloned()
            {
                // The use is already recorded as pending: an approval error,
                // or the turn dropping this call while it waits, closes it as
                // not run.
                let waiting = PendingUse::new(shared, call.use_id);
                let status = self
                    .approvals
                    .hold_in_process(crate::domain::approval::InProcessCall {
                        session: grant.session,
                        owner: grant.owner.clone(),
                        prompter,
                        server_slug: slug,
                        server_name: "shared MCP server".to_owned(),
                        tool_name: tool.clone(),
                        arguments,
                        wait: None,
                    })
                    .await?;
                waiting.settled();
                if let Some(text) =
                    crate::domain::approval::refusal(status, grant.owner.email_str(), &tool)
                {
                    shared.finish(call.use_id, false).await;
                    return Ok(tool_result_response(id, text));
                }
            }
        }

        // The turn that asked must still be the one running.
        let current = self.sessions.authorize(token).await;
        if !current.is_ok_and(|current| current.prompter == grant.prompter) {
            shared.finish(call.use_id, false).await;
            return Ok(tool_result_response(
                id,
                "The original turn ended; this tool did not run.".into(),
            ));
        }

        let result = transport
            .exchange(grant.session, principal, call.upstream, request)
            .await;
        match result {
            Ok(result) => {
                let succeeded = result["isError"] != true;
                shared.finish(call.use_id, succeeded).await;
                result_response(&id, result)
            }
            Err(error) => {
                tracing::warn!(?error, "shared MCP exchange failed");
                shared.finish(call.use_id, false).await;
                Ok(tool_result_response(
                    id,
                    "The shared server's tool could not complete. Its outcome may be unknown; check state before retrying writes.".into(),
                ))
            }
        }
    }
}

/// A shared use recorded as pending while its call waits for the owner's
/// approval. Dropped unsettled (an error, or the call's future dropped), it
/// finishes the use as not run, so the use history never keeps an open use.
struct PendingUse {
    shared: Option<Arc<dyn SharedServers>>,
    use_id: uuid::Uuid,
}

impl PendingUse {
    fn new(shared: &Arc<dyn SharedServers>, use_id: uuid::Uuid) -> Self {
        Self {
            shared: Some(Arc::clone(shared)),
            use_id,
        }
    }

    /// The wait ended; the caller finishes the use from here on.
    fn settled(mut self) {
        self.shared = None;
    }
}

impl Drop for PendingUse {
    fn drop(&mut self) {
        let Some(shared) = self.shared.take() else {
            return;
        };
        let use_id = self.use_id;
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move { shared.finish(use_id, false).await });
            }
            Err(_) => {
                tracing::warn!(%use_id, "a shared use was left pending with no runtime to close it")
            }
        }
    }
}
