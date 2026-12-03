use crate::domain::models::{
    CallToolResultExt, Error, MacroUserIdStr, McpServer, McpServerRecord, SharedServer, UseOutcome,
};
use crate::domain::ports::{McpConnector, McpServerHttp, McpServerStore};
use crate::domain::service::sharing::{
    ServerShareGate, ServerUse, UseGrant, UseRefusal, marked_read_only, use_record,
};
use ai_toolset::{
    AsyncToolCollection, RequestContext, RequestSchema, SearchableTool, ToolCallError, ToolInfo,
    ToolResult, ToolSet, ToolSetError,
};
use rmcp::RoleClient;
use rmcp::model::{CallToolRequestParams, CallToolResult, Tool};
use rmcp::service::Peer;
use schemars::Schema;
use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::Arc;

#[cfg(test)]
mod test;

const MANGLED_PREFIX: &str = "mcp__";
const MANGLED_SEPARATOR: &str = "__";
/// Model providers reject tool names that do not match
/// `^[a-zA-Z0-9_-]{1,128}$`, and they validate the whole tool array: a single
/// malformed name fails every request in the conversation, not just calls to
/// that tool.
const MAX_MANGLED_LEN: usize = 128;
/// Substituted when the server segment sanitizes to nothing, so a mangled
/// name can never contain an empty segment.
const EMPTY_SERVER_SEGMENT: &str = "server";
/// Substituted when the tool segment sanitizes to nothing.
const EMPTY_TOOL_SEGMENT: &str = "tool";
/// Floor for truncating the server segment, so a very long tool name cannot
/// squeeze the server segment down to nothing. Must exceed both placeholders.
const MIN_TRUNCATED_SEGMENT: usize = 8;

/// The characters model providers accept in a tool name.
fn is_allowed(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// Replaces every run of disallowed characters with a single `_` and trims
/// leading and trailing underscores.
///
/// `collapse_underscores` additionally collapses runs of underscores into one.
/// The server segment needs that: [`MangledName::parse`] splits on the first
/// `__`, so a server segment containing `__` would make the split report the
/// wrong server name.
fn sanitize_segment(raw: &str, collapse_underscores: bool) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_disallowed_run = false;
    for c in raw.chars() {
        let next = if is_allowed(c) {
            in_disallowed_run = false;
            c
        } else if in_disallowed_run {
            continue;
        } else {
            in_disallowed_run = true;
            '_'
        };
        if collapse_underscores && next == '_' && out.ends_with('_') {
            continue;
        }
        out.push(next);
    }
    out.trim_matches('_').to_owned()
}

/// Shortens an already sanitized (so ASCII) segment to at most `max` bytes,
/// dropping any underscore left dangling at the cut and falling back to
/// `placeholder` if nothing survives.
fn fit_segment(segment: &mut String, max: usize, placeholder: &str) {
    if segment.len() <= max {
        return;
    }
    segment.truncate(max);
    while segment.ends_with('_') {
        segment.pop();
    }
    if segment.is_empty() {
        segment.push_str(placeholder);
    }
}

/// A mangled tool name plus whether sanitizing had to change it.
struct Mangled {
    /// The sanitized name, always matching `^[a-zA-Z0-9_-]{1,128}$`.
    name: MangledName,
    /// Set when the sanitized name differs from the raw `server__tool` join,
    /// i.e. the raw names would have been rejected by the provider.
    sanitized: bool,
}

/// A mangled tool name in the format `mcp__<server>__<tool>`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct MangledName(String);

impl Mangled {
    /// Builds `mcp__<server>__<tool>`, sanitizing both segments so the result
    /// always matches `^[a-zA-Z0-9_-]{1,128}$`.
    ///
    /// Server names are human-readable display names (`Google Sheets`), so
    /// they routinely contain characters providers reject. Sanitizing here
    /// rather than where the name is written also covers names already
    /// persisted, and keeps every future source of the name covered.
    ///
    /// Truncation is safe for dispatch: the unmangled tool name is kept on
    /// [`RegisteredTool`] and is what gets sent to the peer.
    fn new(server_name: &str, tool_name: &str) -> Self {
        let mut server = sanitize_segment(server_name, true);
        let mut tool = sanitize_segment(tool_name, false);

        if server.is_empty() {
            server = EMPTY_SERVER_SEGMENT.to_owned();
        }
        if tool.is_empty() {
            tool = EMPTY_TOOL_SEGMENT.to_owned();
        }

        let budget = MAX_MANGLED_LEN - MANGLED_PREFIX.len() - MANGLED_SEPARATOR.len();
        if server.len() + tool.len() > budget {
            let server_max = budget.saturating_sub(tool.len()).max(MIN_TRUNCATED_SEGMENT);
            fit_segment(&mut server, server_max, EMPTY_SERVER_SEGMENT);
        }
        if server.len() + tool.len() > budget {
            fit_segment(&mut tool, budget - server.len(), EMPTY_TOOL_SEGMENT);
        }

        let sanitized = server != server_name || tool != tool_name;
        Self {
            name: MangledName(format!("{MANGLED_PREFIX}{server}{MANGLED_SEPARATOR}{tool}")),
            sanitized,
        }
    }
}

impl MangledName {
    fn parse(s: &str) -> Option<(&str, &str)> {
        s.strip_prefix(MANGLED_PREFIX)?
            .split_once(MANGLED_SEPARATOR)
    }

    fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for MangledName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

struct RegisteredTool {
    peer: Peer<RoleClient>,
    tool: Tool,
    /// The shared server this tool belongs to (an index into
    /// [`McpToolSet::shared`]); `None` for the user's own server. Set when
    /// the tool is registered, never read back out of its name.
    shared: Option<usize>,
}

/// One connected server and its tools, before they are registered.
struct Discovered {
    /// The name its tools are listed under.
    name: String,
    client: McpServer,
    tools: Vec<Tool>,
    shared: Option<usize>,
}

/// Dispatches tool calls to connected MCP servers using name-mangled routing.
///
/// Every tool is exposed as `mcp__<server_name>__<tool_name>` to guarantee
/// uniqueness across servers. A server a teammate shared is listed under
/// [`SharedServer::namespace`], after the user's own servers, so it can
/// never take a name one of theirs holds; every call to one of its tools
/// passes the share gate first.
pub struct McpToolSet {
    tools: BTreeMap<MangledName, RegisteredTool>,
    /// Kept alive so the background transport tasks aren't cancelled.
    _connections: Vec<McpServer>,
    /// The user this toolset was built for, for correlating tool-call
    /// failures in logs: never a shared server's owner.
    user_id: Option<MacroUserIdStr<'static>>,
    /// Servers teammates shared with the user, and the gate their calls pass.
    shared: Vec<SharedServer>,
    gate: Option<Arc<dyn ServerShareGate>>,
}

/// Connect to `record` and list its tools; `None` (logged) when either fails.
async fn discover<S: McpServerStore>(
    record: &McpServerRecord,
    http: &impl McpServerHttp,
    server_store: Arc<S>,
    name: String,
    shared: Option<usize>,
) -> Option<Discovered> {
    let client = record
        .connect(http, server_store)
        .await
        .inspect_err(|e| {
            tracing::warn!(
                server = %record.server_name,
                shared = shared.is_some(),
                error = ?e,
                "failed to connect"
            );
        })
        .ok()?;

    let tools = match client.list_all_tools().await {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(
                server = %record.server_name,
                shared = shared.is_some(),
                error = ?e,
                "failed to list tools"
            );
            let _ = client.cancel().await;
            return None;
        }
    };

    Some(Discovered {
        name,
        client,
        tools,
        shared,
    })
}

impl McpToolSet {
    /// Connect to every server in `records` concurrently, discover tools, and
    /// register them. Credential updates (e.g. refreshed OAuth tokens) are
    /// persisted through `server_store`.
    ///
    /// Servers that fail to connect or list tools are silently skipped.
    #[tracing::instrument(skip_all)]
    pub async fn new<S: McpServerStore>(
        records: &[McpServerRecord],
        http: &impl McpServerHttp,
        server_store: Arc<S>,
    ) -> Self {
        let user_id = records.first().map(|r| r.user_id.clone());
        let futs = records.iter().filter(|r| r.enabled).map(|record| {
            discover(
                record,
                http,
                server_store.clone(),
                record.server_name.clone(),
                None,
            )
        });
        let discovered = futures::future::join_all(futs).await;
        Self::register(user_id, discovered.into_iter().flatten(), Vec::new(), None)
    }

    /// `principal`'s own servers in `records`, plus `shared` servers
    /// teammates shared with them. A shared server is dialed with its
    /// owner's stored token, which never leaves this process: the grantee
    /// gets tool names, schemas and results only. Every call to one of its
    /// tools first passes `gate` for the caller, then is recorded there: a
    /// revoked share stops the next call. Hidden servers are not loaded.
    /// Logs name `principal`, whose toolset this is, never an owner.
    #[tracing::instrument(skip_all, fields(shared = shared.len(), user_id = %principal))]
    pub async fn with_shared<S: McpServerStore>(
        principal: &MacroUserIdStr<'static>,
        records: &[McpServerRecord],
        shared: Vec<SharedServer>,
        http: &impl McpServerHttp,
        server_store: Arc<S>,
        gate: Arc<dyn ServerShareGate>,
    ) -> Self {
        let shared: Vec<SharedServer> = shared.into_iter().filter(|s| !s.hidden).collect();
        let own = records.iter().filter(|r| r.enabled).map(|record| {
            discover(
                record,
                http,
                server_store.clone(),
                record.server_name.clone(),
                None,
            )
        });
        let theirs = shared.iter().enumerate().map(|(index, shared)| {
            discover(
                &shared.server,
                http,
                server_store.clone(),
                shared.namespace(),
                Some(index),
            )
        });
        // Own servers first: a shared tool can never take an own tool's name.
        let (own, theirs) = futures::join!(
            futures::future::join_all(own),
            futures::future::join_all(theirs)
        );
        Self::register(
            Some(principal.clone()),
            own.into_iter().chain(theirs).flatten(),
            shared,
            Some(gate),
        )
    }

    /// Build from servers a test already connected, own first.
    #[cfg(test)]
    pub(crate) async fn from_clients(
        principal: &MacroUserIdStr<'static>,
        own: Vec<(String, McpServer)>,
        shared: Vec<(SharedServer, McpServer)>,
        gate: Arc<dyn ServerShareGate>,
    ) -> Self {
        let mut discovered = Vec::new();
        for (name, client) in own {
            let tools = client.list_all_tools().await.unwrap_or_default();
            discovered.push(Discovered {
                name,
                client,
                tools,
                shared: None,
            });
        }
        let mut servers = Vec::new();
        for (index, (server, client)) in shared.into_iter().enumerate() {
            let tools = client.list_all_tools().await.unwrap_or_default();
            discovered.push(Discovered {
                name: server.namespace(),
                client,
                tools,
                shared: Some(index),
            });
            servers.push(server);
        }
        Self::register(
            Some(principal.clone()),
            discovered.into_iter(),
            servers,
            Some(gate),
        )
    }

    /// Register the tools of already connected servers, in order: the first
    /// to claim a name keeps it.
    fn register(
        user_id: Option<MacroUserIdStr<'static>>,
        discovered: impl Iterator<Item = Discovered>,
        shared: Vec<SharedServer>,
        gate: Option<Arc<dyn ServerShareGate>>,
    ) -> Self {
        let mut tools = BTreeMap::new();
        let mut connections = Vec::new();
        for server in discovered {
            let Discovered {
                name: server_name,
                client,
                tools: server_tools,
                shared: shared_index,
            } = server;
            for tool in server_tools {
                let Mangled {
                    name: mangled,
                    sanitized,
                } = Mangled::new(&server_name, &tool.name);

                if sanitized && shared_index.is_none() {
                    tracing::warn!(
                        user_id = ?user_id,
                        server = %server_name,
                        tool = %tool.name,
                        %mangled,
                        "sanitized tool name to satisfy the provider tool-name pattern"
                    );
                }

                if tools.contains_key(&mangled) {
                    tracing::warn!(
                        user_id = ?user_id,
                        server = %server_name,
                        tool = %tool.name,
                        %mangled,
                        "skipping duplicate tool"
                    );
                    continue;
                }

                tools.insert(
                    mangled,
                    RegisteredTool {
                        peer: client.peer().clone(),
                        tool,
                        shared: shared_index,
                    },
                );
            }
            connections.push(client);
        }

        Self {
            tools,
            _connections: connections,
            user_id,
            shared,
            gate,
        }
    }

    /// The shared server serving `name`, and the gate its calls pass. A
    /// shared tool with no gate cannot be built ([`Self::with_shared`] is
    /// the only way to load one).
    fn shared_of(&self, name: &str) -> Option<(&SharedServer, &Arc<dyn ServerShareGate>, &Tool)> {
        let entry = self.tools.get(&MangledName(name.to_owned()))?;
        let shared = self.shared.get(entry.shared?)?;
        Some((shared, self.gate.as_ref()?, &entry.tool))
    }

    /// Whether `name` is a tool of a server a teammate shared.
    pub fn is_shared_tool(&self, name: &str) -> bool {
        self.tools
            .get(&MangledName(name.to_owned()))
            .is_some_and(|entry| entry.shared.is_some())
    }

    /// Whether this toolset owns a mangled name, without cloning its catalog.
    pub fn contains_tool(&self, name: &str) -> bool {
        self.tools.contains_key(&MangledName(name.to_owned()))
    }

    /// Returns `true` when no tools were discovered.
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// The full catalog of MCP tools, public for hosts that compose this
    /// toolset outside [`CombinedToolSet`] (see the `mcp_select` crate).
    pub fn searchable_catalog(&self) -> Vec<SearchableTool> {
        self.catalog()
    }

    /// The full catalog of MCP tools (mangled name + description + input schema)
    /// for on-demand loading via tool search.
    fn catalog(&self) -> Vec<SearchableTool> {
        self.tools
            .iter()
            .map(|(mangled, entry)| SearchableTool {
                name: mangled.as_str().to_string(),
                description: entry
                    .tool
                    .description
                    .as_deref()
                    .unwrap_or_default()
                    .to_string(),
                schema: Schema::from((*entry.tool.input_schema).clone()),
            })
            .collect()
    }

    /// Distinct names of the connected MCP servers that contributed tools,
    /// sorted for a stable prompt. Derived from the mangled tool keys so it
    /// reflects the servers actually serving searchable tools this request.
    fn toolset_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .tools
            .keys()
            .filter_map(|mangled| MangledName::parse(mangled.as_str()))
            .map(|(server, _tool)| server.to_string())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    #[tracing::instrument(skip(self, arguments), err, fields(user_id = ?self.user_id))]
    async fn call_tool(
        &self,
        name: &str,
        arguments: serde_json::Map<String, serde_json::Value>,
    ) -> Result<CallToolResult, Error> {
        let key = MangledName(name.to_owned());
        let entry = self
            .tools
            .get(&key)
            .ok_or_else(|| Error::UnknownTool(name.to_owned()))?;

        let params = CallToolRequestParams::new(entry.tool.name.clone()).with_arguments(arguments);

        entry
            .peer
            .call_tool(params)
            .await
            .map_err(|e| Error::ToolCall(e.to_string()))
    }

    /// Send one call to the server that serves `tool_name` and shape its
    /// answer for the loop.
    async fn dispatch(
        &self,
        tool_name: &str,
        arguments: serde_json::Map<String, serde_json::Value>,
    ) -> Result<ToolResult<serde_json::Value>, ToolSetError> {
        let result = match self.call_tool(tool_name, arguments).await {
            Ok(result) => result,
            Err(Error::UnknownTool(name)) => {
                return Err(ToolSetError::NotFound(name));
            }
            Err(e) => {
                let description = e.to_string();
                return Ok(Err(ToolCallError {
                    internal_error: anyhow::anyhow!("{}", &description),
                    description,
                }));
            }
        };

        if result.is_error.unwrap_or(false) {
            let description = result.error_description();
            Ok(Err(ToolCallError {
                internal_error: anyhow::anyhow!("{}", &description),
                description,
            }))
        } else {
            Ok(Ok(result.into_value()))
        }
    }
}

impl<Context: Send + Sync + 'static> ToolSet<Context> for McpToolSet {
    fn dispatch_tool_call<'a>(
        &'a self,
        _context: Context,
        request_context: RequestContext,
        tool_name: &'a str,
        json: &'a serde_json::Value,
    ) -> Pin<
        Box<dyn Future<Output = Result<ToolResult<serde_json::Value>, ToolSetError>> + 'a + Send>,
    > {
        Box::pin(async move {
            let arguments = match json {
                serde_json::Value::Object(map) => map.clone(),
                _ => serde_json::Map::new(),
            };
            // A tool registered as shared never runs without its gate.
            let shared = self
                .tools
                .get(&MangledName(tool_name.to_owned()))
                .is_some_and(|entry| entry.shared.is_some());
            if !shared {
                return self.dispatch(tool_name, arguments).await;
            }
            let Some((shared, gate, tool)) = self.shared_of(tool_name) else {
                return Ok(Err(ToolCallError {
                    description: UseRefusal::NotShared.to_string(),
                    internal_error: anyhow::anyhow!("shared tool has no gate"),
                }));
            };
            let principal = request_context.user_id.clone();
            let read_only = marked_read_only(tool);
            let refuse = |refusal: UseRefusal| {
                tracing::info!(
                    tool = %tool.name,
                    refusal = %refusal,
                    "shared server call refused"
                );
                Ok(Err(ToolCallError {
                    description: refusal.to_string(),
                    internal_error: anyhow::anyhow!("shared server call refused"),
                }))
            };
            let decision = gate
                .authorize(ServerUse {
                    principal: &principal,
                    owner: &shared.server.user_id,
                    server_url: &shared.server.url,
                    tool: &tool.name,
                    read_only,
                    attended: request_context.attended,
                })
                .await;
            let use_id = match decision {
                // Already on record as pending, before it is sent.
                Ok(UseGrant::Shared { use_id, .. }) => use_id,
                // Only when the caller is the owner: their own call.
                Ok(UseGrant::Own(_)) => return self.dispatch(tool_name, arguments).await,
                // Nothing could be recorded, so neither can the refusal.
                Err(UseRefusal::NotRecorded) => return refuse(UseRefusal::NotRecorded),
                Err(refusal) => {
                    gate.record(use_record(
                        shared,
                        &principal,
                        &tool.name,
                        read_only,
                        UseOutcome::Refused,
                    ))
                    .await;
                    return refuse(refusal);
                }
            };
            let result = self.dispatch(tool_name, arguments).await;
            let outcome = match &result {
                Ok(Ok(_)) => UseOutcome::Ok,
                _ => UseOutcome::Error,
            };
            gate.finish(use_id, outcome).await;
            result
        })
    }

    fn request_schemas(&self) -> Option<Vec<RequestSchema>> {
        let schemas: Vec<_> = self
            .tools
            .iter()
            .map(|(mangled, entry)| RequestSchema {
                name: mangled.as_str().to_string(),
                description: entry
                    .tool
                    .description
                    .as_deref()
                    .unwrap_or_default()
                    .to_string(),
                schema: Schema::from((*entry.tool.input_schema).clone()),
            })
            .collect();

        if schemas.is_empty() {
            None
        } else {
            Some(schemas)
        }
    }

    fn searchable_toolset_names(&self) -> Vec<String> {
        self.toolset_names()
    }

    fn routing_description<'a>(&'a self, tool_name: &'a str) -> Option<ToolInfo> {
        let (server_name, original_name) = MangledName::parse(tool_name)?;
        let key = MangledName(tool_name.to_owned());
        let display_name = self
            .tools
            .get(&key)
            .and_then(|entry| entry.tool.title.clone());
        Some(ToolInfo::ExternalTool {
            service_name: server_name.to_owned(),
            tool_name: original_name.to_owned(),
            display_name,
        })
    }
}

/// Wraps a static [`AsyncToolCollection`] and an optional [`McpToolSet`],
/// presenting them as a single toolset to the AI loop.
pub struct CombinedToolSet<T> {
    static_tools: Arc<AsyncToolCollection<T>>,
    mcp_tools: McpToolSet,
}

impl<T> CombinedToolSet<T> {
    /// Build a combined toolset from the static tools and the user's MCP servers.
    ///
    /// Credential updates from the MCP connections (e.g. refreshed OAuth
    /// tokens) are persisted through `server_store`.
    pub async fn new<S: McpServerStore>(
        static_tools: Arc<AsyncToolCollection<T>>,
        records: &[McpServerRecord],
        http: &impl McpServerHttp,
        server_store: Arc<S>,
    ) -> Self {
        let mcp_tools = McpToolSet::new(records, http, server_store).await;
        Self {
            static_tools,
            mcp_tools,
        }
    }
}

impl<T: Send + Sync + 'static> ToolSet<T> for CombinedToolSet<T> {
    fn dispatch_tool_call<'a>(
        &'a self,
        context: T,
        request_context: RequestContext,
        tool_name: &'a str,
        json: &'a serde_json::Value,
    ) -> Pin<
        Box<dyn Future<Output = Result<ToolResult<serde_json::Value>, ToolSetError>> + 'a + Send>,
    > {
        if tool_name.starts_with(MANGLED_PREFIX) {
            self.mcp_tools
                .dispatch_tool_call(context, request_context, tool_name, json)
        } else {
            self.static_tools
                .dispatch_tool_call(context, request_context, tool_name, json)
        }
    }

    fn request_schemas(&self) -> Option<Vec<RequestSchema>> {
        // Only the static (first-party) tools are sent on every request. MCP
        // tools are loaded on demand via the `SearchTools` tool — they are
        // surfaced through `searchable_catalog`, not here — so a large/growing
        // MCP catalog never bloats the request.
        self.static_tools.request_schemas()
    }

    fn searchable_catalog(&self) -> Vec<SearchableTool> {
        self.mcp_tools.catalog()
    }

    fn searchable_toolset_names(&self) -> Vec<String> {
        self.mcp_tools.toolset_names()
    }

    fn routing_description<'a>(&'a self, tool_name: &'a str) -> Option<ToolInfo> {
        if tool_name.starts_with(MANGLED_PREFIX) {
            <McpToolSet as ToolSet<T>>::routing_description(&self.mcp_tools, tool_name)
        } else {
            self.static_tools.routing_description(tool_name)
        }
    }
}
