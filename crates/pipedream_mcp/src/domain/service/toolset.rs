use crate::domain::models::{MacroUserIdStr, PipedreamConnection, SharedConnection, UseOutcome};
use crate::domain::ports::McpConnection;
use crate::domain::service::sharing::{ConnectionUse, ShareGate, UseGrant, UseRefusal, use_record};
use ai_toolset::{
    RequestContext, RequestSchema, SearchableTool, ToolCallError, ToolInfo, ToolResult, ToolSet,
    ToolSetError,
};
use mcp_toolset::{ConnectedServer, RemoteMcpToolSet};
use std::pin::Pin;
use std::sync::Arc;

/// Connections other people shared with this toolset's user, by app, and
/// the gate every call to one of them passes.
struct Shared {
    by_app: Vec<SharedConnection>,
    gate: Arc<dyn ShareGate>,
}

/// The tools of a user's Pipedream-connected apps.
///
/// Connecting is this crate's business - one session per enabled app through
/// Pipedream's remote MCP server, which injects the account's credentials
/// server-side. Everything after the connections are open (tool discovery,
/// name mangling, dispatch) is [`RemoteMcpToolSet`]'s, shared with every
/// other MCP-backed toolset.
pub struct PipedreamToolSet {
    tools: RemoteMcpToolSet,
    shared: Option<Shared>,
}

impl PipedreamToolSet {
    /// Connect to every enabled app in `records` concurrently, discover
    /// tools, and register them.
    ///
    /// Apps that fail to connect or list tools are skipped with a warning.
    #[tracing::instrument(skip_all)]
    pub async fn new<C: McpConnection>(
        records: &[PipedreamConnection],
        connection: Arc<C>,
    ) -> Self {
        let user_id = records.first().map(|r| r.user_id.to_string());
        Self::connect_all(records, connection, user_id).await
    }

    /// Connect `records`, naming `subject` (whose tools these are) in logs.
    async fn connect_all<C: McpConnection>(
        records: &[PipedreamConnection],
        connection: Arc<C>,
        subject: Option<String>,
    ) -> Self {
        let futs = records.iter().filter(|r| r.enabled).map(|record| {
            let connection = connection.clone();
            async move {
                let client = connection
                    .connect(record)
                    .await
                    .inspect_err(|e| {
                        tracing::warn!(
                            user_id = %record.user_id,
                            server = %record.server_name,
                            app = %record.app_slug,
                            error = ?e,
                            "failed to connect"
                        );
                    })
                    .ok()?;
                Some(ConnectedServer {
                    name: record.server_name.clone(),
                    client,
                    app: Some(record.app_slug.clone()),
                })
            }
        });
        let servers: Vec<ConnectedServer> = futures::future::join_all(futs)
            .await
            .into_iter()
            .flatten()
            .collect();

        Self {
            tools: RemoteMcpToolSet::from_connected(servers, subject).await,
            shared: None,
        }
    }

    /// The user's own connections in `records`, plus `shared` connections
    /// other people shared with them. A shared connection's session is the
    /// owner's (its record is the owner's), and every call to one of its
    /// tools first passes `gate` for the caller, then is recorded there:
    /// a revoked share stops the next call. Logs name `principal`, whose
    /// toolset this is, never an owner.
    #[tracing::instrument(skip_all, fields(shared = shared.len(), user_id = %principal))]
    pub async fn with_shared<C: McpConnection>(
        principal: &MacroUserIdStr<'static>,
        records: &[PipedreamConnection],
        shared: Vec<SharedConnection>,
        connection: Arc<C>,
        gate: Arc<dyn ShareGate>,
    ) -> Self {
        let mut all = records.to_vec();
        all.extend(shared.iter().map(|shared| shared.connection.clone()));
        let mut toolset = Self::connect_all(&all, connection, Some(principal.to_string())).await;
        if shared.is_empty() {
            return toolset;
        }
        toolset.shared = Some(Shared {
            by_app: shared,
            gate,
        });
        toolset
    }

    /// The shared connection serving `tool_name`, when it is one.
    fn shared_of(&self, tool_name: &str) -> Option<(&SharedConnection, &Arc<dyn ShareGate>)> {
        let shared = self.shared.as_ref()?;
        let app = self.tools.app_of(tool_name)?;
        shared
            .by_app
            .iter()
            .find(|connection| connection.connection.app_slug == app)
            .map(|connection| (connection, &shared.gate))
    }

    /// The app (toolkit) slug that serves `tool_name`, when it is one of
    /// these tools: taken from the connection record that registered it,
    /// never looked up by display name, which need not be unique.
    pub fn app_slug_of(&self, tool_name: &str) -> Option<&str> {
        self.tools.app_of(tool_name)
    }

    /// Returns `true` when no tools were discovered.
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// The full catalog of MCP tools, public for hosts that compose this
    /// toolset (see the `mcp_select` crate).
    pub fn searchable_catalog(&self) -> Vec<SearchableTool> {
        self.tools.searchable_catalog()
    }
}

impl<Context: Send + Sync + 'static> ToolSet<Context> for PipedreamToolSet {
    fn dispatch_tool_call<'a>(
        &'a self,
        context: Context,
        request_context: RequestContext,
        tool_name: &'a str,
        json: &'a serde_json::Value,
    ) -> Pin<
        Box<dyn Future<Output = Result<ToolResult<serde_json::Value>, ToolSetError>> + 'a + Send>,
    > {
        let Some((shared, gate)) = self.shared_of(tool_name) else {
            return self
                .tools
                .dispatch_tool_call(context, request_context, tool_name, json);
        };
        Box::pin(async move {
            let principal = request_context.user_id.clone();
            let action = self.tools.upstream_name(tool_name).unwrap_or(tool_name);
            let refuse = |refusal: UseRefusal| {
                tracing::info!(
                    app = %shared.connection.app_slug,
                    action,
                    refusal = %refusal,
                    "shared connection call refused"
                );
                Ok(Err(ToolCallError {
                    description: refusal.to_string(),
                    internal_error: anyhow::anyhow!("shared connection call refused"),
                }))
            };
            let decision = gate
                .authorize(ConnectionUse {
                    principal: &principal,
                    owner: &shared.connection.user_id,
                    app_slug: &shared.connection.app_slug,
                    action,
                })
                .await;
            let use_id = match decision {
                // Already on record as pending, before it is sent.
                Ok(UseGrant::Shared { use_id, .. }) => use_id,
                // Only when the caller is the owner: their own call.
                Ok(UseGrant::Own(_)) => {
                    return self
                        .tools
                        .dispatch_tool_call(context, request_context, tool_name, json)
                        .await;
                }
                // Nothing could be recorded, so neither can the refusal.
                Err(UseRefusal::NotRecorded) => return refuse(UseRefusal::NotRecorded),
                Err(refusal) => {
                    gate.record(use_record(
                        shared,
                        &principal,
                        action,
                        false,
                        UseOutcome::Refused,
                    ))
                    .await;
                    return refuse(refusal);
                }
            };
            let result = self
                .tools
                .dispatch_tool_call(context, request_context, tool_name, json)
                .await;
            let outcome = match &result {
                Ok(Ok(_)) => UseOutcome::Ok,
                _ => UseOutcome::Error,
            };
            gate.finish(use_id, outcome).await;
            result
        })
    }

    fn request_schemas(&self) -> Option<Vec<RequestSchema>> {
        ToolSet::<Context>::request_schemas(&self.tools)
    }

    fn searchable_catalog(&self) -> Vec<SearchableTool> {
        self.tools.searchable_catalog()
    }

    fn searchable_toolset_names(&self) -> Vec<String> {
        ToolSet::<Context>::searchable_toolset_names(&self.tools)
    }

    fn routing_description<'a>(&'a self, tool_name: &'a str) -> Option<ToolInfo> {
        ToolSet::<Context>::routing_description(&self.tools, tool_name)
    }
}
