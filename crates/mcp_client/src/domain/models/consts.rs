/// The name our MCP client publishes to servers on connect and in OAuth
/// client registration: the product brand name.
pub fn mcp_client_name() -> &'static str {
    &brand::brand().name
}

/// GitHub's hosted MCP server. A user's Macro GitHub account link authorizes
/// it; see [`crate::domain::service::WithLinkedGithub`].
pub const GITHUB_MCP_SERVER_URL: &str = "https://api.githubcopilot.com/mcp";
