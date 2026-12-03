//! A direct runner's meta-tools on Macro's server (experiment, off unless
//! the runner's config sends `x-amalgament-catalog: direct`); see
//! [`crate::domain::direct_tools`].
//!
//! `SearchTools` and `DescribeTool` are answered here from the public
//! server's own listing, read as the session owner exactly as a `tools/list`
//! is. `CallTool` is rewritten into a `tools/call` of the tool it names
//! before the proxy's actor, approval and turn checks run, so nothing about
//! how a call is judged changes.

use super::*;
use crate::domain::direct_tools::{
    CALL_TOOL, DESCRIBE_TOOL, SEARCH_TOOLS, code_mode_refusal, describe, example_call,
    is_code_mode, search, unwrap_call,
};
use crate::domain::model::{SessionGrant, tool_result_response};
use serde_json::{Value, json};

/// What a direct runner's `tools/call` on Macro's server is.
#[derive(Debug, PartialEq)]
pub(super) enum MetaCall {
    /// An ordinary tool: nothing to do.
    NotMeta,
    /// `SearchTools` or `DescribeTool`, answered from the catalog.
    Lookup,
    /// `CallTool`, now rewritten in place into the call it names.
    Unwrapped,
    /// `CallTool` naming nothing it can run: answered with this.
    Refused(String),
}

/// Classify `request`, a `tools/call`, and rewrite a `CallTool` in place
/// into a call of the tool it names.
///
/// A tool that spends the owner's access takes an `acting_as`; a call that
/// leaves it out is made as the requester, the choice every such schema
/// says to prefer and the one that never spends the owner's access in a
/// turn somebody else prompted (in the owner's own turn the two are the
/// same person).
pub(super) fn meta_call(request: &mut Value) -> MetaCall {
    match request["params"]["name"].as_str().unwrap_or_default() {
        // A direct caller has no code mode, called by name or not.
        name if is_code_mode(name) => MetaCall::Refused(code_mode_refusal(name)),
        SEARCH_TOOLS | DESCRIBE_TOOL => MetaCall::Lookup,
        CALL_TOOL => match unwrap_call(&request["params"]["arguments"]) {
            Err(text) => MetaCall::Refused(text),
            Ok(call) => {
                let mut arguments = call.arguments;
                if spends_owner_access(MACRO_SERVER_SLUG, &call.name)
                    && let Some(object) = arguments.as_object_mut()
                    && !object.contains_key(ai_toolset::actor::ACTING_AS)
                {
                    object.insert(ai_toolset::actor::ACTING_AS.to_owned(), json!("requester"));
                }
                request["params"]["name"] = Value::String(call.name);
                request["params"]["arguments"] = arguments;
                MetaCall::Unwrapped
            }
        },
        _ => MetaCall::NotMeta,
    }
}

/// The notifications a direct caller may send Macro's server: MCP's
/// lifecycle ones, which name no tool and run nothing. `cancelled` stays so
/// an agent giving up on a held call withdraws its card.
pub(super) const DIRECT_NOTIFICATIONS: [&str; 2] =
    ["notifications/initialized", "notifications/cancelled"];

/// The body a direct caller (the sandboxed coder, a chat runner) may send
/// Macro's server for `bytes`: one JSON-RPC request object with an id, as
/// read here (so a duplicate key cannot be judged one way and run
/// another), or one of [`DIRECT_NOTIFICATIONS`]. A batch, any other
/// notification, a response, or anything else that is not a single
/// request is refused before it is sent, since only a single request
/// passes the direct-tool gate (Security review, 2026-11-27).
pub(super) fn allowed_direct_request(bytes: &[u8]) -> Result<bytes::Bytes, EgressError> {
    let refused = || {
        EgressError::Unroutable("direct tools take one JSON-RPC request at a time".into())
    };
    let value: Value = serde_json::from_slice(bytes).map_err(|_| refused())?;
    let object = value.as_object().ok_or_else(refused)?;
    let method = object
        .get("method")
        .and_then(Value::as_str)
        .ok_or_else(refused)?;
    let request = object.get("id").is_some_and(|id| !id.is_null());
    if !request && !DIRECT_NOTIFICATIONS.contains(&method) {
        return Err(EgressError::Unroutable(format!(
            "{} is not sent for direct tools; only requests with an id are",
            method.chars().take(64).collect::<String>()
        )));
    }
    serde_json::to_vec(&value)
        .map(bytes::Bytes::from)
        .map_err(|error| EgressError::Internal(rootcause::report!(error).into()))
}

/// What a direct caller is told when it calls by name a tool it was not
/// listed: nothing was sent.
pub(super) fn unlisted_refusal(tool: &str) -> String {
    format!(
        "{} is not one of your listed tools, so nothing ran. Find the tool you need with \
         SearchTools, read it with DescribeTool, and run it with CallTool.",
        tool.trim()
    )
}

/// A tool result for `id` carrying `text`, not an error.
fn tool_text_response(id: Value, text: String) -> Result<ProxyResponse, EgressError> {
    let body = serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {"content": [{"type": "text", "text": text}]},
    }))
    .map_err(|error| EgressError::Internal(rootcause::report!(error).into()))?;
    let mut response = ProxyResponse::new(full_body(body.into()));
    response.headers_mut().insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/json"),
    );
    Ok(response)
}

/// The tools a direct runner had described in each session's running turn,
/// in memory per replica. A second `DescribeTool` of the same tool in the
/// same turn is answered briefly with a call to make instead of the whole
/// schema again: weaker models otherwise re-read a long schema in a loop
/// and never call the tool (proof run, 2026-11-25: 192 descriptions of
/// CreateRoutine, no call).
#[derive(Default)]
pub(super) struct DescribedTools(
    std::sync::Mutex<
        std::collections::HashMap<
            crate::domain::model::AgentSessionId,
            (Option<String>, std::collections::HashSet<String>),
        >,
    >,
);

/// The most sessions [`DescribedTools`] remembers before it starts over.
const DESCRIBED_SESSIONS: usize = 4_096;

impl DescribedTools {
    /// Note that `tool` was described in `turn` of `session`; whether it
    /// already was.
    pub(super) fn note(
        &self,
        session: crate::domain::model::AgentSessionId,
        turn: Option<String>,
        tool: &str,
    ) -> bool {
        let mut sessions = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if sessions.len() >= DESCRIBED_SESSIONS && !sessions.contains_key(&session) {
            sessions.clear();
        }
        let entry = sessions.entry(session).or_default();
        if entry.0 != turn {
            *entry = (turn, std::collections::HashSet::new());
        }
        !entry.1.insert(tool.to_owned())
    }
}

/// What a lookup answers when the catalog cannot be read.
const CATALOG_UNREADABLE: &str =
    "The workspace's tool catalog could not be read just now; nothing was done. Try once more.";

impl<Sessions, Credentials, Tokens, Forward, Approvals>
    EgressServiceImpl<Sessions, Credentials, Tokens, Forward, Approvals>
where
    Sessions: SessionAuthority,
    Credentials: McpCredentials,
    Tokens: GithubTokens,
    Forward: Forwarder + 'static,
    Approvals: OwnerApprovals,
{
    /// Answer `request`, a `SearchTools` or `DescribeTool` call, from the
    /// public server's listing as the owner is listed it: the same tools an
    /// outside MCP client gets, each that spends the owner's access with
    /// its `acting_as` choice.
    #[tracing::instrument(skip_all, err, fields(session_id = %grant.session, tool = tracing::field::Empty, listed = tracing::field::Empty))]
    pub(super) async fn direct_lookup(
        &self,
        grant: &SessionGrant,
        destination: &McpDestination,
        request: &Value,
    ) -> Result<ProxyResponse, EgressError> {
        let id = request["id"].clone();
        let tool = request["params"]["name"].as_str().unwrap_or_default();
        let span = tracing::Span::current();
        span.record("tool", tool);
        let catalog = match self.direct_catalog(grant, destination).await? {
            Ok(catalog) => catalog,
            Err(text) => return Ok(tool_result_response(id, text)),
        };
        span.record("listed", catalog.len());
        let arguments = &request["params"]["arguments"];
        if tool == SEARCH_TOOLS {
            let query = arguments["query"].as_str().unwrap_or_default();
            if query.trim().is_empty() {
                return Ok(tool_result_response(
                    id,
                    "SearchTools needs `query`: what you want to do, in plain words.".to_owned(),
                ));
            }
            return tool_text_response(id, search(&catalog, query, arguments["limit"].as_u64()));
        }
        let name = arguments["name"].as_str().unwrap_or_default().trim();
        let turn = grant
            .prompter
            .as_ref()
            .map(|prompter| prompter.action_id.to_string());
        if catalog.iter().any(|tool| tool["name"] == name)
            && self.described.note(grant.session, turn, name)
        {
            return tool_text_response(id, repeat_describe(&catalog, name));
        }
        match describe(&catalog, name) {
            Some(text) => tool_text_response(id, text),
            None => Ok(tool_result_response(
                id,
                format!("There is no workspace tool named \"{name}\". Use SearchTools to find one."),
            )),
        }
    }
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
    /// The public tools a direct caller may search, describe and call: the
    /// public server's listing as the owner is listed it ([`catalog`]).
    /// `Err` is what the caller is told when it cannot be read.
    pub(super) async fn direct_catalog(
        &self,
        grant: &SessionGrant,
        destination: &McpDestination,
    ) -> Result<Result<Vec<Value>, String>, EgressError> {
        let upstream = match self
            .resolve_upstream(grant, &grant.owner, destination, true)
            .await?
        {
            Ok(upstream) => upstream,
            Err(text) => return Ok(Err(text)),
        };
        let transport = match self.deployment_upstream(destination, upstream.url()) {
            Some(deployment) => Arc::clone(&deployment.actor_mcp),
            None => self
                .actor_mcp
                .clone()
                .ok_or(EgressError::Unauthenticated("actor transport unavailable"))?,
        };
        let listing = json!({"jsonrpc": "2.0", "id": "direct-catalog", "method": "tools/list"});
        match transport
            .exchange(grant.session, grant.owner.clone(), upstream, listing)
            .await
        {
            Ok(listed) => Ok(Ok(catalog(listed))),
            Err(error) => {
                tracing::warn!(?error, "could not read the public catalog for a direct caller");
                Ok(Err(CATALOG_UNREADABLE.to_owned()))
            }
        }
    }

    /// Whether a direct caller's `CallTool` may run `tool`: only a tool of
    /// its catalog, never one the listing leaves out (code mode among
    /// them). `Some` is what it is told instead.
    pub(super) async fn direct_call_refusal(
        &self,
        grant: &SessionGrant,
        destination: &McpDestination,
        tool: &str,
    ) -> Result<Option<String>, EgressError> {
        let catalog = match self.direct_catalog(grant, destination).await? {
            Ok(catalog) => catalog,
            Err(text) => return Ok(Some(text)),
        };
        if catalog.iter().any(|listed| listed["name"] == tool) {
            return Ok(None);
        }
        Ok(Some(format!(
            "There is no workspace tool named \"{tool}\" you can call. Use SearchTools to find one."
        )))
    }
}

/// The tools of `listed`, a `tools/list` result, as a direct caller may call
/// them: a tool that already takes an actor choice of its own is left out
/// (as every listing does), and so is code mode, which no direct caller
/// has; each that spends the owner's access is given the `acting_as`
/// choice.
fn catalog(mut listed: Value) -> Vec<Value> {
    let mut tools = match listed["tools"].take() {
        Value::Array(tools) => tools,
        _ => Vec::new(),
    };
    tools.retain(|tool| {
        !tool["inputSchema"]["properties"]
            .as_object()
            .is_some_and(|properties| properties.contains_key(ai_toolset::actor::ACTING_AS))
            && !is_code_mode(tool["name"].as_str().unwrap_or_default())
    });
    for tool in &mut tools {
        if spends_owner_access(MACRO_SERVER_SLUG, tool["name"].as_str().unwrap_or_default())
            && let Some(schema) = tool["inputSchema"].as_object_mut()
        {
            ai_toolset::actor::add_actor_schema(schema);
        }
    }
    tools
}

/// The brief answer to a second description of `name` in one turn: call it.
fn repeat_describe(catalog: &[Value], name: &str) -> String {
    let example = catalog
        .iter()
        .find(|tool| tool["name"] == name)
        .map(example_call)
        .unwrap_or_else(|| json!({}));
    format!(
        "You already have {name}'s schema from earlier in this turn. Do not describe it \
         again: call it now with CallTool, name \"{name}\", and its arguments, such as \
         CallTool {}",
        json!({"name": name, "arguments": example})
    )
}
