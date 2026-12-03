//! Reading a connected app's records through its Composio tools, for
//! imports through a mapping. Each execution is billed and counted by the
//! proxy's usage recorder (`ProxyPurpose::Import`).

use std::sync::Arc;

use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::ports::ConnectionStore;
use pipedream_mcp::outbound::composio::{composio_user_id, toolkit_slug};
use provider_transport::{ComposioProxy, ProxyPurpose, ToolExecution, TransportError};

use crate::domain::ports::mapped::{AppReadError, AppRecords, AppTool};

#[cfg(test)]
mod test;

/// Reads apps the person connected through Composio.
pub struct ComposioRecords<Store> {
    store: Arc<Store>,
    proxy: ComposioProxy,
}

impl<Store> ComposioRecords<Store> {
    /// Read through `proxy` (built with the process's usage recorder) for
    /// the connections in `store`.
    pub fn new(store: Arc<Store>, proxy: ComposioProxy) -> Self {
        Self { store, proxy }
    }
}

impl<Store: ConnectionStore> ComposioRecords<Store> {
    /// The person's enabled connection to `toolkit`.
    async fn connection(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &str,
    ) -> Result<pipedream_mcp::domain::models::PipedreamConnection, AppReadError> {
        self.store
            .load(user, toolkit)
            .await
            .map_err(|error| {
                AppReadError::Failed(anyhow::anyhow!("loading the connection: {error:?}"))
            })?
            .filter(|connection| connection.enabled)
            .ok_or_else(|| AppReadError::NotConnected(toolkit.to_owned()))
    }
}

fn transport_error(error: TransportError, toolkit: &str) -> AppReadError {
    match error {
        TransportError::RateLimited { retry_after } => AppReadError::RateLimited { retry_after },
        TransportError::AuthRequired => AppReadError::NotConnected(toolkit.to_owned()),
        TransportError::Unsupported(what) => {
            AppReadError::Refused(format!("{what} is not supported"))
        }
        other if other.is_transient() => AppReadError::Failed(other.into()),
        other => AppReadError::Refused(other.to_string()),
    }
}

/// Whether a failed tool's message says the app is rate limiting.
fn says_rate_limited(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("429")
        || message.contains("rate limit")
        || message.contains("too many requests")
}

#[async_trait::async_trait]
impl<Store: ConnectionStore> AppRecords for ComposioRecords<Store> {
    async fn tools(
        &self,
        _user: &MacroUserIdStr<'static>,
        toolkit: &str,
    ) -> Result<Vec<AppTool>, AppReadError> {
        let tools = self
            .proxy
            .list_tools(toolkit_slug(toolkit))
            .await
            .map_err(|error| transport_error(error, toolkit))?;
        Ok(tools
            .into_iter()
            .map(|tool| AppTool {
                slug: tool.slug,
                description: tool.description,
                input_schema: tool.input_schema,
                tags: tool.tags,
            })
            .collect())
    }

    async fn account(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &str,
    ) -> Result<String, AppReadError> {
        Ok(self.connection(user, toolkit).await?.account_id)
    }

    #[tracing::instrument(skip(self, arguments), err)]
    async fn read(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &str,
        tool: &str,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, AppReadError> {
        let connection = self.connection(user, toolkit).await?;
        let outcome = self
            .proxy
            .execute_tool(ToolExecution {
                tool_slug: tool,
                connected_account_id: &connection.account_id,
                composio_user_id: &composio_user_id(user.as_ref()),
                // The connection is stored under Macro's slug for the app;
                // Composio knows it by its toolkit's.
                toolkit: toolkit_slug(toolkit),
                purpose: ProxyPurpose::Import,
                arguments,
            })
            .await
            .map_err(|error| transport_error(error, toolkit))?;
        if outcome.successful {
            return Ok(outcome.data);
        }
        // The tool's message can echo request content: it decides the
        // error's kind but is never kept.
        match outcome.error.as_deref() {
            Some(message) if says_rate_limited(message) => {
                Err(AppReadError::RateLimited { retry_after: None })
            }
            // Possibly a passing provider failure: the copier retries it a
            // bounded number of times before giving up.
            _ => Err(AppReadError::Failed(anyhow::anyhow!(
                "{tool} answered with an error"
            ))),
        }
    }
}
