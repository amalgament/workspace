/// Browsing the catalog of connectable apps.
pub mod catalog;
/// Completion and revocation of Pipedream connections.
pub mod connect;
/// Discover suitable connectors before asking a user to authorize them.
pub mod discovery;
/// Connecting and disconnecting apps from a tool, finished by the person.
pub mod intents;
/// Ending connections made once to import, and deleting their provider
/// accounts until the provider confirms.
pub mod one_time;
/// Sharing a connection with the owner's team, and deciding each use.
pub mod sharing;
/// Connecting an app with a pasted API key or token.
pub mod token_connect;
/// The Pipedream MCP tool set.
pub mod toolset;

pub use catalog::browse_catalog;
pub use connect::{
    PipedreamConnectError, complete_connect_connection, complete_pipedream_connection,
    connect_app_for, disconnect_mcp_server, start_connect_session,
};
pub use toolset::PipedreamToolSet;
