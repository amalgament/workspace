//! Composio's MCP: one tool router session per connected app, configured
//! like Pipedream's flat per-app tools (no search or meta tools), and the
//! toolkit's tool listing for discovery.
//!
//! Docs: <https://docs.composio.dev/reference/api-reference/tool-router/postToolRouterSession>,
//! <https://docs.composio.dev/docs/sessions-via-mcp> (direct tools; the MCP
//! endpoint takes the same `x-api-key`), and
//! <https://docs.composio.dev/reference/api-reference/tools/getTools>.

use super::{API_KEY_HEADER, CachedSession, ComposioClient, composio_user_id, json};
use crate::domain::models::{MacroUserIdStr, McpServer, PipedreamConnection};
use crate::domain::ports::{ConnectorCapabilities, McpConnection};
use crate::domain::service::discovery::ConnectorTool;
use crate::outbound::api::{McpUpstream, McpUpstreamCall, connect_mcp};
use anyhow::Context;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::Deserialize;
use std::time::{Duration, Instant};

/// How long a tool router session is reused before a fresh one is created.
/// Reuse keeps one upstream URL for an MCP conversation that spans requests.
const SESSION_TTL: Duration = Duration::from_secs(30 * 60);

/// The most tools discovery lists for one toolkit.
const TOOLS_PAGE_LIMIT: &str = "100";

impl ComposioClient {
    /// The MCP URL of a tool router session serving `record`'s app for its
    /// user, scoped to `record`'s account when it has one.
    async fn session_url(&self, record: &PipedreamConnection) -> anyhow::Result<url::Url> {
        let user_id = composio_user_id(record.user_id.as_ref());
        let key = (
            user_id.clone(),
            record.app_slug.clone(),
            record.account_id.clone(),
        );
        if let Some(cached) = self
            .sessions
            .lock()
            .map_err(|_| anyhow::anyhow!("Composio session cache is poisoned"))?
            .get(&key)
            .filter(|cached| cached.valid_until > Instant::now())
        {
            return Ok(cached.url.clone());
        }

        // Composio's slug for the app the row names.
        let toolkit = super::toolkit_slug(&record.app_slug);
        let mut body = serde_json::json!({
            "user_id": user_id,
            "toolkits": { "enable": [toolkit] },
            // Direct tools: the app's own tools, no search, meta, workbench
            // or connection management in front of them.
            "manage_connections": { "enable": false },
            "workbench": { "enable": false },
            "search": { "enable": false },
            "preload": { "tools": "all" },
            "execute": { "enable_multi_execute": false },
        });
        if !record.account_id.is_empty() {
            body["connected_accounts"] = serde_json::json!({ toolkit: [record.account_id] });
        }
        let response = self
            .request(reqwest::Method::POST, "/tool_router/session")
            .json(&body)
            .send()
            .await
            .context("creating Composio tool router session")?;
        let session: SessionResponse = json(response).await?;
        let url = url::Url::parse(&session.mcp.url).context("Composio MCP url is not a url")?;

        self.sessions
            .lock()
            .map_err(|_| anyhow::anyhow!("Composio session cache is poisoned"))?
            .insert(
                key,
                CachedSession {
                    url: url.clone(),
                    valid_until: Instant::now() + SESSION_TTL,
                },
            );
        Ok(url)
    }
}

impl McpUpstream for ComposioClient {
    #[tracing::instrument(skip_all, err, fields(app = %record.app_slug, user_id = %record.user_id))]
    async fn upstream(&self, record: &PipedreamConnection) -> anyhow::Result<McpUpstreamCall> {
        let url = self.session_url(record).await?;
        let mut api_key = HeaderValue::from_str(&self.config.api_key)
            .map_err(|_| anyhow::anyhow!("the Composio API key is not a header value"))?;
        api_key.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert(HeaderName::from_static(API_KEY_HEADER), api_key);
        Ok(McpUpstreamCall {
            url,
            bearer_token: None,
            headers,
        })
    }
}

impl McpConnection for ComposioClient {
    fn is_configured(&self) -> bool {
        true
    }

    #[tracing::instrument(skip_all, err, fields(app = %record.app_slug, user_id = %record.user_id))]
    async fn connect(&self, record: &PipedreamConnection) -> anyhow::Result<McpServer> {
        connect_mcp(self.upstream(record).await?).await
    }
}

impl ConnectorCapabilities for ComposioClient {
    /// The toolkit's tools as listed by Composio; names are the tool slugs a
    /// session serves, and listing needs no connected account.
    #[tracing::instrument(skip(self, _user_id), err)]
    async fn tools(
        &self,
        _user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> anyhow::Result<Vec<ConnectorTool>> {
        let response = self
            .request(reqwest::Method::GET, "/tools")
            .query(&[
                ("toolkit_slug", super::toolkit_slug(app_slug)),
                ("limit", TOOLS_PAGE_LIMIT),
            ])
            .send()
            .await
            .context("listing Composio tools")?;
        let tools: ToolsResponse = json(response).await?;
        Ok(tools
            .items
            .into_iter()
            .map(|tool| ConnectorTool {
                name: tool.slug,
                description: tool.description,
            })
            .collect())
    }
}

#[derive(Deserialize)]
struct SessionResponse {
    mcp: SessionMcp,
}

#[derive(Deserialize)]
struct SessionMcp {
    url: String,
}

#[derive(Deserialize)]
struct ToolsResponse {
    items: Vec<ToolItem>,
}

#[derive(Deserialize)]
struct ToolItem {
    slug: String,
    #[serde(default)]
    description: String,
}
