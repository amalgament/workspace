//! AI tools over the user's custom MCP servers.

use crate::domain::models::known_server;
use crate::domain::ports::McpServerStore;
use crate::domain::service::{AddServerError, AddedBy, AddedServer, ServerDirectory};
use ai_toolset::{
    AsyncTool, AsyncToolCollection, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations,
    ToolCallError, ToolResult,
};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Sharing a custom server with the owner's team.
pub mod sharing;

#[cfg(test)]
mod test;

/// Service context for the custom MCP server tools.
///
/// The directory is optional because the tool schemas ship with the shared
/// chat toolset while only hosts holding the MCP credentials key can build
/// the store. Where it is absent, calls fail with a clear error.
pub struct McpServerToolContext<Store> {
    /// The user's custom MCP servers, where the host wired them.
    pub servers: Option<ServerDirectory<Store>>,
    /// What the sharing tools need; unwired unless the host says otherwise
    /// ([`Self::with_sharing`]).
    pub sharing: sharing::McpServerSharingToolContext<Store>,
    /// The workspace app's origin, for the page where the person turns an
    /// added server on and signs in ([`SIGN_IN_PAGE_PATH`]). Without it the
    /// answer names Settings instead.
    pub app_origin: Option<String>,
}

/// The workspace page, under the app origin, where a person confirms a
/// server an agent added (it shows the exact URL) and signs in. The path
/// names the server only by its display name, never its URL.
pub const SIGN_IN_PAGE_PATH: &str = "/app/connect/mcp/";

impl<Store> Clone for McpServerToolContext<Store> {
    fn clone(&self) -> Self {
        Self {
            servers: self.servers.clone(),
            sharing: self.sharing.clone(),
            app_origin: self.app_origin.clone(),
        }
    }
}

impl<Store> McpServerToolContext<Store> {
    /// A context whose tools add servers to `servers`.
    pub fn wired(servers: ServerDirectory<Store>) -> Self {
        Self {
            servers: Some(servers),
            sharing: sharing::McpServerSharingToolContext::unwired(),
            app_origin: None,
        }
    }

    /// Hand out sign-in links under `origin`, the workspace app.
    #[must_use]
    pub fn with_app_origin(mut self, origin: impl Into<String>) -> Self {
        self.app_origin = Some(origin.into());
        self
    }

    /// Also wire the sharing tools.
    pub fn with_sharing(mut self, sharing: sharing::McpServerSharingToolContext<Store>) -> Self {
        self.sharing = sharing;
        self
    }

    /// A context with no server store: every tool call fails with a clear
    /// error.
    pub fn unwired() -> Self {
        Self {
            servers: None,
            sharing: sharing::McpServerSharingToolContext::unwired(),
            app_origin: None,
        }
    }
}

/// The custom MCP server toolset.
pub fn mcp_server_toolset<Store>() -> AsyncToolCollection<McpServerToolContext<Store>>
where
    Store: McpServerStore,
    anyhow::Error: From<Store::Err>,
{
    AsyncToolCollection::new().add_tool::<ConnectMcpServer, McpServerToolContext<Store>>()
}

/// Add a custom MCP server to the user's connections.
#[derive(Debug, Clone, Deserialize, JsonSchema, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ConnectMcpServer",
    description = "Add a remote MCP server to the current user's connections, so their agents and chats can use its tools, and get the link where they turn it on and sign in. Use when the user asks to connect, add, or install an MCP server, or to reach an app only an MCP server offers (Zapier, for one). For a known server, pass its name as `url` (known: zapier) and you need no address. Otherwise pass the URL the user gave you, or the official remote MCP URL you are sure of; never guess one. The user approves adding it, then opens the link the result gives them: it shows the exact address, and nothing is used until they turn it on there and sign in. Give them that link with one plain sentence; never ask them for a password, key or token. Its tools are available in new conversations once they finish. A URL the user already has is left as it is."
)]
pub struct ConnectMcpServer {
    /// The server's URL.
    #[schemars(
        description = "The MCP server's streamable HTTP URL, e.g. `https://mcp.linear.app/mcp` (https on a public host), or the name of a known server: `zapier`."
    )]
    pub url: String,
    /// Display name for the server.
    #[schemars(
        description = "Short display name for the server, e.g. `Linear`. Its tools are listed under this name."
    )]
    pub server_name: String,
}

impl ToolAnnotated for ConnectMcpServer {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::destructive("Connect MCP server");
}

/// Response from [`ConnectMcpServer`].
#[derive(Debug, Serialize, JsonSchema, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectMcpServerResponse {
    /// The server's display name. The answer never carries the server's
    /// URL: some URLs hold a key, and the model has no use for it.
    pub server_name: String,
    /// Whether the user already had this server before the call.
    pub already_connected: bool,
    /// Whether the server holds the user's sign-in.
    pub authenticated: bool,
    /// Whether the server's tools are turned on.
    pub enabled: bool,
    /// What happened and what the user still has to do.
    pub summary: String,
}

#[async_trait]
impl<Store> AsyncTool<McpServerToolContext<Store>> for ConnectMcpServer
where
    Store: McpServerStore,
    anyhow::Error: From<Store::Err>,
{
    type Output = ConnectMcpServerResponse;

    // The URL is never recorded: some servers carry a key in it.
    #[tracing::instrument(skip_all, fields(user_id = %request_context.user_id), err)]
    async fn call(
        &self,
        service_context: ServiceContext<McpServerToolContext<Store>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        let servers = service_context
            .servers
            .as_ref()
            .ok_or_else(|| ToolCallError {
                description: "Connecting MCP servers is not available here.".to_owned(),
                internal_error: anyhow::anyhow!("MCP server store not wired into this host"),
            })?;
        let (url, server_name) = self.resolved();
        let added = servers
            .add(request_context.user_id, url, server_name, AddedBy::Agent)
            .await
            .map_err(|error| match error {
                AddServerError::InvalidUrl(_)
                | AddServerError::NonPublicDestination(_)
                | AddServerError::EmptyName => ToolCallError {
                    description: error.to_string(),
                    internal_error: anyhow::anyhow!("invalid ConnectMcpServer arguments: {error}"),
                },
                AddServerError::Store(error) => ToolCallError {
                    description: "Could not save the MCP server.".to_owned(),
                    internal_error: error,
                },
            })?;
        Ok(ConnectMcpServerResponse::new(
            added,
            service_context.app_origin.as_deref(),
        ))
    }
}

impl ConnectMcpServer {
    /// The URL and display name to add: a known server's official address
    /// when `url` names one (`zapier`), otherwise what the call gave.
    pub fn resolved(&self) -> (&str, &str) {
        match known_server(&self.url) {
            Some(known) => (
                known.url,
                if self.server_name.trim().is_empty() {
                    known.name
                } else {
                    self.server_name.as_str()
                },
            ),
            None => (self.url.as_str(), self.server_name.as_str()),
        }
    }
}

/// The answer for a host that hands out no sign-in link.
impl From<AddedServer> for ConnectMcpServerResponse {
    fn from(added: AddedServer) -> Self {
        Self::new(added, None)
    }
}

/// The page where the person turns `name` on and signs in.
fn sign_in_link(origin: &str, name: &str) -> String {
    let encoded: String = url::form_urlencoded::byte_serialize(name.as_bytes())
        .collect::<String>()
        .replace('+', "%20");
    format!("{}{SIGN_IN_PAGE_PATH}{encoded}", origin.trim_end_matches('/'))
}

impl ConnectMcpServerResponse {
    /// The answer for `added`, with the sign-in page under `origin` when the
    /// host gave one. It carries no URL of the server's, only its display
    /// name, its state and the URL-free sign-in page.
    pub fn new(added: AddedServer, origin: Option<&str>) -> Self {
        let already_connected = matches!(added, AddedServer::Existing(_));
        let record = match added {
            AddedServer::New(record) | AddedServer::Existing(record) => record,
        };
        let authenticated = record.credentials.is_some();
        let name = &record.server_name;
        let finish = match origin {
            Some(origin) => format!(
                "Give the user this link to turn it on and sign in: {}",
                sign_in_link(origin, name)
            ),
            None => format!(
                "The user turns it on and signs in under Settings, Connections, next to {name}."
            ),
        };
        let summary = match (already_connected, authenticated, record.enabled) {
            (false, _, _) => format!(
                "Added {name}, turned off until the user confirms it. {finish}"
            ),
            (true, false, _) => format!("{name} was already added but is not signed in. {finish}"),
            (true, true, false) => format!("{name} is already connected but turned off. {finish}"),
            (true, true, true) => format!("{name} is already connected."),
        };
        Self {
            server_name: record.server_name,
            already_connected,
            authenticated,
            enabled: record.enabled,
            summary,
        }
    }
}
