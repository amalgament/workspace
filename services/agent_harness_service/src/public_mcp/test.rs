use mcp_auth_proxy::domain::redirect_uri::{RedirectTrust, RedirectUriPolicy};

use super::*;

#[test]
fn default_redirect_hosts_trust_cursor_web_agent_callbacks() {
    let policy = RedirectUriPolicy::new(DEFAULT_MCP_ALLOWED_REDIRECT_HOSTS);

    assert_eq!(
        policy.trust("https://cursor.com/agents/mcp/oauth/callback"),
        Some(RedirectTrust::Trusted)
    );
    assert_eq!(
        policy.trust("https://www.cursor.com/agents/mcp/oauth/callback"),
        Some(RedirectTrust::Trusted)
    );
}

#[tokio::test]
async fn configured_service_host_can_initialize_but_other_hosts_are_rejected() {
    use axum::{
        Router,
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt as _;
    #[derive(Clone)]
    struct Empty;
    impl rmcp::ServerHandler for Empty {}
    let service = StreamableHttpService::new(
        || Ok(Empty),
        Arc::new(LocalSessionManager::default()),
        server_config("mcp.example.test".into(), "agent-harness-service".into()),
    );
    let app = Router::new().nest_service("/mcp", service);
    for (host, expected) in [
        ("agent-harness-service:8080", StatusCode::OK),
        ("unconfigured.test", StatusCode::FORBIDDEN),
    ] {
        let response = app.clone().oneshot(Request::post("/mcp")
            .header("host", host)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#)).unwrap()).await.unwrap();
        assert_eq!(response.status(), expected);
    }
}

#[test]
fn the_advertised_resource_is_the_transport_url_clients_connect_to() {
    // Own host: the transport lives at /mcp.
    assert_eq!(
        harness_mcp_resource("https://mcp.example.com"),
        "https://mcp.example.com/mcp"
    );
    // Mounted under /mcp: never a doubled /mcp/mcp, which MCP clients refuse.
    assert_eq!(
        harness_mcp_resource("https://console.example.com/mcp"),
        "https://console.example.com/mcp"
    );
    assert_eq!(
        harness_mcp_resource("https://console.example.com/mcp/"),
        "https://console.example.com/mcp"
    );
}

/// The public MCP listing (ChatGPT and every other client, and the coder's
/// cut of it) offers web search only where `TAVILY_API_KEY` wired it.
#[test]
fn the_public_listing_offers_web_search_only_when_wired() {
    let tools = ai_tools::tools_for(ai_tools::AiHost::Mcp).toolset;
    for name in ["WebSearch", "WebFetch"] {
        assert_eq!(
            tools.tools.contains_key(name),
            ai_tools::web_search_wired(),
            "{name}"
        );
    }
}
