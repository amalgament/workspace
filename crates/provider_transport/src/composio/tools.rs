//! Running a connected app's Composio tools: listing a toolkit's tools with
//! their input schemas, and executing one for a connected account.
//!
//! Docs: <https://docs.composio.dev/reference/api-reference/tools/getTools>
//! and <https://docs.composio.dev/reference/api-reference/tools/postToolsExecuteByToolSlug>.
//! A tool execution is billed like a proxy call, so every one is counted.

use serde::Deserialize;

use super::{API_KEY_HEADER, ComposioProxy, composio_failure};
use crate::error::TransportError;
use crate::usage::{ProxyPurpose, ProxyUsage};

/// The most tools one listing page asks for.
const TOOLS_PAGE_LIMIT: &str = "100";

/// The most listing pages read for one toolkit, so a huge toolkit cannot
/// keep a request open.
const MAX_TOOL_PAGES: usize = 5;

/// One tool a toolkit offers.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolMetadata {
    /// The tool's slug, which executes it.
    pub slug: String,
    /// What the tool does.
    pub description: String,
    /// The JSON schema of its arguments.
    pub input_schema: serde_json::Value,
    /// Composio's tags (for example `readOnlyHint`).
    pub tags: Vec<String>,
}

/// A tool to execute for a connected account.
#[derive(Debug)]
pub struct ToolExecution<'a> {
    /// The tool's slug.
    pub tool_slug: &'a str,
    /// Composio's id for the connected account.
    pub connected_account_id: &'a str,
    /// The Composio user id the account belongs to.
    pub composio_user_id: &'a str,
    /// The toolkit, for usage accounting.
    pub toolkit: &'a str,
    /// Why the tool runs, for usage accounting.
    pub purpose: ProxyPurpose,
    /// The tool's arguments.
    pub arguments: serde_json::Value,
}

/// What a tool execution answered.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutcome {
    /// Whether the tool reports success.
    pub successful: bool,
    /// What it returned.
    pub data: serde_json::Value,
    /// Its error message, when it failed. Never logged: it can echo request
    /// content.
    pub error: Option<String>,
}

impl ComposioProxy {
    /// The tools `toolkit` offers, with their input schemas. Listing needs
    /// no connected account and is not billed.
    #[tracing::instrument(name = "composio.list_tools", skip(self), err)]
    pub async fn list_tools(&self, toolkit: &str) -> Result<Vec<ToolMetadata>, TransportError> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_TOOL_PAGES {
            let mut query = vec![("toolkit_slug", toolkit), ("limit", TOOLS_PAGE_LIMIT)];
            if let Some(cursor) = cursor.as_deref() {
                query.push(("cursor", cursor));
            }
            let response = self
                .http
                .get(format!(
                    "{}/tools",
                    self.config.api_url.trim_end_matches('/')
                ))
                .header(API_KEY_HEADER, &self.config.api_key)
                .query(&query)
                .send()
                .await
                .map_err(|error| TransportError::Send(error.without_url()))?;
            if !response.status().is_success() {
                return Err(composio_failure(response).await);
            }
            let page: ToolsPage = response.json().await.map_err(|error| {
                TransportError::Proxy(format!("decoding the tool listing: {error}"))
            })?;
            tools.extend(page.items.into_iter().map(|tool| ToolMetadata {
                slug: tool.slug,
                description: tool.description,
                input_schema: tool.input_parameters,
                tags: tool.tags,
            }));
            match page.next_cursor.filter(|next| !next.is_empty()) {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        Ok(tools)
    }

    /// Execute one tool for a connected account. Every call is counted,
    /// failures included. A tool that ran and failed is an `Ok` outcome
    /// with `successful` false; only Composio's own refusals are errors.
    #[tracing::instrument(
        name = "composio.execute_tool",
        skip_all,
        err,
        fields(otel.kind = "client", toolkit = call.toolkit, tool = call.tool_slug, purpose = call.purpose.as_str())
    )]
    pub async fn execute_tool(
        &self,
        call: ToolExecution<'_>,
    ) -> Result<ToolOutcome, TransportError> {
        let result = self.send_tool(&call).await;
        if let Some(usage) = &self.usage {
            usage.record(ProxyUsage {
                link_id: None,
                toolkit: call.toolkit.to_owned(),
                purpose: call.purpose,
                failed: result.as_ref().map_or(true, |outcome| !outcome.successful),
            });
        }
        result
    }

    async fn send_tool(&self, call: &ToolExecution<'_>) -> Result<ToolOutcome, TransportError> {
        if !is_tool_slug(call.tool_slug) {
            return Err(TransportError::Unsupported(
                "a tool slug outside A-Z, 0-9 and _",
            ));
        }
        let body = serde_json::json!({
            "connected_account_id": call.connected_account_id,
            "user_id": call.composio_user_id,
            "arguments": call.arguments,
        });
        let response = self
            .http
            .post(format!(
                "{}/tools/execute/{}",
                self.config.api_url.trim_end_matches('/'),
                call.tool_slug
            ))
            .header(API_KEY_HEADER, &self.config.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|error| TransportError::Send(error.without_url()))?;
        if !response.status().is_success() {
            return Err(composio_failure(response).await);
        }
        let body = read_capped(response, MAX_TOOL_ANSWER_BYTES).await?;
        let answer: ExecuteAnswer = serde_json::from_slice(&body)
            .map_err(|error| TransportError::Proxy(format!("decoding the tool answer: {error}")))?;
        Ok(ToolOutcome {
            successful: answer.successful,
            data: answer.data,
            error: answer.error.filter(|error| !error.is_empty()),
        })
    }
}

/// The largest tool answer read: the proxy's download cap, so one oversized
/// page cannot exhaust memory. Larger answers are refused, still counted.
pub const MAX_TOOL_ANSWER_BYTES: usize = crate::COMPOSIO_MAX_DOWNLOAD_BYTES;

/// A response body of at most `limit` bytes, or [`TransportError::TooLarge`].
async fn read_capped(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, TransportError> {
    let too_large = |size: usize| TransportError::TooLarge { size, limit };
    if let Some(length) = response.content_length()
        && length > limit as u64
    {
        return Err(too_large(usize::try_from(length).unwrap_or(usize::MAX)));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| TransportError::Send(error.without_url()))?
    {
        if body.len() + chunk.len() > limit {
            return Err(too_large(body.len() + chunk.len()));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// The charset a tool slug may use; anything else is not placed in a path.
fn is_tool_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug
            .chars()
            .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_')
}

#[derive(Deserialize)]
struct ToolsPage {
    items: Vec<ToolItem>,
    #[serde(default)]
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct ToolItem {
    slug: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    input_parameters: serde_json::Value,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Deserialize)]
struct ExecuteAnswer {
    #[serde(default)]
    data: serde_json::Value,
    #[serde(default)]
    successful: bool,
    #[serde(default)]
    error: Option<String>,
}
