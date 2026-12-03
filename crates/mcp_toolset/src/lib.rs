#![deny(missing_docs)]
//! An [`ai_toolset::ToolSet`] over already-connected MCP servers.
//!
//! Every MCP-backed toolset in Macro needs the same three things once it has
//! live sessions in hand: list each server's tools, expose them under
//! provider-safe mangled names (`mcp__<server>__<tool>`), and route a call by
//! that name back to the right peer with the tool's real name. This crate is
//! that shared piece, and nothing else - it does not know how a session was
//! opened. `pipedream_mcp` connects through Pipedream's remote server and the
//! in-process agent runtime dials the servers it was handed over ACP; both
//! end here.

mod call_tool_result;
mod mangle;
mod toolset;

pub use call_tool_result::CallToolResultExt;
pub use mangle::unmangle;
pub use toolset::{ConnectedServer, Error, ListedServer, RemoteMcpToolSet};

use rmcp::RoleClient;
use rmcp::model::{ClientConfig, Implementation, ProtocolVersion};
use rmcp::service::RunningService;

/// The name our MCP client publishes to servers on connect: the product
/// brand name.
pub fn mcp_client_name() -> &'static str {
    &brand::brand().name
}

/// A connected MCP server session.
pub type McpServer = RunningService<RoleClient, ClientConfig>;

/// Build the client info sent to MCP servers during initialization.
///
/// Pins the protocol version to [`ProtocolVersion::LATEST_WITH_INITIALIZE`].
/// rmcp's default is the newest version it knows (2026-07-28), which has no
/// `initialize` call, yet `serve` always opens with `initialize`. Servers that
/// know that version refuse the handshake instead of negotiating down (Google,
/// Datadog, Zendesk, GitHub).
pub fn client_info() -> ClientConfig {
    ClientConfig::new(
        Default::default(),
        Implementation::new(mcp_client_name(), env!("CARGO_PKG_VERSION")),
    )
    .with_protocol_version(ProtocolVersion::LATEST_WITH_INITIALIZE)
}
