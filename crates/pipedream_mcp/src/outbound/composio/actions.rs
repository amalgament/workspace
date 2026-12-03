//! What Composio says about a toolkit's action: whether it is marked
//! read-only, from the tool's tags (`readOnlyHint`, `destructiveHint`, the
//! MCP tool hints Composio tags its tools with). A view-only share runs only
//! actions marked read-only and not destructive.
//!
//! Docs: <https://docs.composio.dev/reference/api-reference/tools/getToolsByToolSlug>.

use super::{ComposioClient, json};
use crate::domain::ports::ActionMetadata;
use anyhow::Context;
use serde::Deserialize;
use std::time::{Duration, Instant};

#[cfg(test)]
mod test;

/// How long an answer is reused. A tool's hints change with Composio's
/// releases, not per call.
const ACTION_TTL: Duration = Duration::from_secs(60 * 60);

/// The tag Composio puts on a tool that only reads.
const READ_ONLY_TAG: &str = "readOnlyHint";
/// The tag Composio puts on a tool that destroys data.
const DESTRUCTIVE_TAG: &str = "destructiveHint";

/// The charset a Composio tool slug uses; anything else is not placed in a
/// path and is unknown.
fn is_tool_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 200
        && slug
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

/// Whether `tags` mark a tool read-only: tagged read-only and not
/// destructive.
fn read_only_from_tags(tags: &[String]) -> bool {
    tags.iter().any(|tag| tag == READ_ONLY_TAG) && !tags.iter().any(|tag| tag == DESTRUCTIVE_TAG)
}

impl ActionMetadata for ComposioClient {
    #[tracing::instrument(skip(self), err)]
    async fn read_only(&self, app_slug: &str, action: &str) -> anyhow::Result<Option<bool>> {
        if !is_tool_slug(action) {
            return Ok(None);
        }
        let key = (app_slug.to_owned(), action.to_owned());
        if let Some((answer, _)) = self
            .actions
            .lock()
            .map_err(|_| anyhow::anyhow!("Composio action cache is poisoned"))?
            .get(&key)
            .filter(|(_, valid_until)| *valid_until > Instant::now())
        {
            return Ok(*answer);
        }

        let response = self
            .request(reqwest::Method::GET, &format!("/tools/{action}"))
            .send()
            .await
            .context("reading a Composio tool")?;
        let answer = if response.status() == reqwest::StatusCode::NOT_FOUND {
            None
        } else {
            let tool: ToolDetail = json(response).await?;
            // A tool of another toolkit says nothing about this app.
            tool.toolkit
                .slug
                .eq_ignore_ascii_case(super::toolkit_slug(app_slug))
                .then(|| read_only_from_tags(&tool.tags))
        };
        self.actions
            .lock()
            .map_err(|_| anyhow::anyhow!("Composio action cache is poisoned"))?
            .insert(key, (answer, Instant::now() + ACTION_TTL));
        Ok(answer)
    }
}

#[derive(Deserialize)]
struct ToolDetail {
    toolkit: ToolDetailToolkit,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Deserialize)]
struct ToolDetailToolkit {
    slug: String,
}
