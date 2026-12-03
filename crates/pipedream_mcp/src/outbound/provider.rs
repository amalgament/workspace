//! Which connections provider a deployment uses, and one client type that
//! is whichever was chosen.
//!
//! Composition roots read `CONNECTIONS_PROVIDER` once at startup and build a
//! [`ConnectionsClient`]; everything downstream is generic over the ports it
//! implements, so imports, tools, egress and the connect routes follow the
//! choice without knowing it.

use crate::domain::models::{
    CatalogEntry, CatalogPage, ConnectApp, ConnectStart, MacroUserIdStr, McpServer,
    PipedreamAccount, PipedreamConnection, ProviderToken,
};
use crate::domain::ports::{
    ActionMetadata, AppToolAnswer, ConnectedAppProxy, ConnectorCapabilities, ConnectorDirectory,
    MacroConnect, McpConnection, PipedreamConnect, ProxyPurpose, ProxyResponse,
    StartConnectionError, TokenConnect, TokenConnectError,
};
use crate::domain::service::discovery::ConnectorTool;
use crate::outbound::api::{McpUpstream, McpUpstreamCall, PipedreamClient};
use crate::outbound::composio::{ComposioClient, ComposioConfig};
use provider_transport::UsageRecorder;
use std::sync::Arc;

#[cfg(test)]
mod test;

/// The service that holds users' app grants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, strum::EnumString, strum::Display)]
#[strum(serialize_all = "snake_case")]
pub enum ConnectionsProvider {
    /// Pipedream Connect, the upstream default.
    #[default]
    Pipedream,
    /// Composio connected accounts.
    Composio,
}

impl ConnectionsProvider {
    /// Parse the `CONNECTIONS_PROVIDER` setting; unset or blank is Pipedream.
    pub fn from_setting(value: Option<&str>) -> anyhow::Result<Self> {
        match value.map(str::trim).filter(|value| !value.is_empty()) {
            None => Ok(Self::Pipedream),
            Some(value) => value.parse().map_err(|_| {
                anyhow::anyhow!(
                    "CONNECTIONS_PROVIDER must be `pipedream` or `composio`, not {value:?}"
                )
            }),
        }
    }
}

/// The client for the deployment's connections provider.
pub enum ConnectionsClient {
    /// Pipedream Connect and its remote MCP server.
    Pipedream(PipedreamClient),
    /// Composio's REST API, proxy and tool router MCP.
    Composio(ComposioClient),
}

impl ConnectionsClient {
    /// The client `provider` calls for. Pipedream's is built by `pipedream`
    /// (`None` when its credentials are unset, leaving connections off), so
    /// a Composio deployment never needs Pipedream credentials. Composio
    /// without its config is a startup error, not a silent fallback.
    pub fn select(
        provider: ConnectionsProvider,
        pipedream: impl FnOnce() -> anyhow::Result<Option<PipedreamClient>>,
        composio: Option<ComposioConfig>,
    ) -> anyhow::Result<Option<Self>> {
        match provider {
            ConnectionsProvider::Pipedream => Ok(pipedream()?.map(Self::Pipedream)),
            ConnectionsProvider::Composio => {
                let config = composio.ok_or_else(|| {
                    anyhow::anyhow!(
                        "CONNECTIONS_PROVIDER=composio needs COMPOSIO_API_KEY_SECRET_NAME"
                    )
                })?;
                Ok(Some(Self::Composio(ComposioClient::new(config)?)))
            }
        }
    }

    /// A Composio proxy that counts each call with `usage`, for reading
    /// connected apps through their tools; `None` on Pipedream, which has no
    /// tool execution path here.
    pub fn counted_composio_proxy(
        &self,
        usage: std::sync::Arc<dyn provider_transport::UsageRecorder>,
    ) -> Option<provider_transport::ComposioProxy> {
        match self {
            Self::Pipedream(_) => None,
            Self::Composio(client) => Some(client.counted_proxy(usage)),
        }
    }

    /// Which provider this client calls.
    pub fn provider(&self) -> ConnectionsProvider {
        match self {
            Self::Pipedream(_) => ConnectionsProvider::Pipedream,
            Self::Composio(_) => ConnectionsProvider::Composio,
        }
    }
}

impl PipedreamConnect for ConnectionsClient {
    fn external_user_id(&self, user: &MacroUserIdStr<'static>) -> String {
        match self {
            Self::Pipedream(client) => client.external_user_id(user),
            Self::Composio(client) => client.external_user_id(user),
        }
    }

    async fn start_connection(
        &self,
        external_user_id: &str,
        app_slug: Option<&str>,
    ) -> Result<ConnectStart, StartConnectionError> {
        match self {
            Self::Pipedream(client) => client.start_connection(external_user_id, app_slug).await,
            Self::Composio(client) => client.start_connection(external_user_id, app_slug).await,
        }
    }

    async fn get_account(&self, account_id: &str) -> anyhow::Result<Option<PipedreamAccount>> {
        match self {
            Self::Pipedream(client) => client.get_account(account_id).await,
            Self::Composio(client) => client.get_account(account_id).await,
        }
    }

    async fn can_connect(&self, app_slug: &str) -> anyhow::Result<bool> {
        match self {
            Self::Pipedream(client) => client.can_connect(app_slug).await,
            Self::Composio(client) => client.can_connect(app_slug).await,
        }
    }

    async fn list_accounts(
        &self,
        external_user_id: &str,
        app_slug: &str,
    ) -> anyhow::Result<Vec<PipedreamAccount>> {
        match self {
            Self::Pipedream(client) => client.list_accounts(external_user_id, app_slug).await,
            Self::Composio(client) => client.list_accounts(external_user_id, app_slug).await,
        }
    }

    async fn delete_account(&self, account_id: &str) -> anyhow::Result<()> {
        match self {
            Self::Pipedream(client) => client.delete_account(account_id).await,
            Self::Composio(client) => client.delete_account(account_id).await,
        }
    }
}

impl ConnectionsClient {
    /// Count every Composio proxy call with `recorder`, in
    /// `composio_proxy_usage_daily`. Pipedream calls are not counted.
    pub fn with_usage(self, recorder: Arc<dyn UsageRecorder>) -> Self {
        match self {
            Self::Pipedream(client) => Self::Pipedream(client),
            Self::Composio(client) => Self::Composio(client.with_usage(recorder)),
        }
    }
}

impl TokenConnect for ConnectionsClient {
    async fn connect_with_token(
        &self,
        external_user_id: &str,
        app_slug: &str,
        token: &ProviderToken,
        account: Option<&str>,
    ) -> Result<String, TokenConnectError> {
        match self {
            // Pipedream's Connect UI collects keys itself; there is no API
            // for handing it one.
            Self::Pipedream(_) => Err(TokenConnectError::Unsupported(app_slug.to_owned())),
            Self::Composio(client) => {
                client
                    .connect_with_token(external_user_id, app_slug, token, account)
                    .await
            }
        }
    }
}

impl ConnectorDirectory for ConnectionsClient {
    async fn search(
        &self,
        user_id: &MacroUserIdStr<'static>,
        search: Option<&str>,
        cursor: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<CatalogPage> {
        match self {
            Self::Pipedream(client) => client.search(user_id, search, cursor, limit).await,
            Self::Composio(client) => client.search(user_id, search, cursor, limit).await,
        }
    }

    async fn retrieve(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> anyhow::Result<Option<CatalogEntry>> {
        match self {
            Self::Pipedream(client) => client.retrieve(user_id, app_slug).await,
            Self::Composio(client) => client.retrieve(user_id, app_slug).await,
        }
    }
}

/// Macro Connect is not wired on a deployment that picks its provider with
/// `CONNECTIONS_PROVIDER`: nobody is on Connect, it serves no app, and its
/// operations refuse. Every `connect_only` branch downstream is therefore
/// never taken, and every connection stays on the chosen provider.
impl MacroConnect for ConnectionsClient {
    async fn connect_only(&self, _user_id: &MacroUserIdStr<'static>) -> bool {
        false
    }

    async fn app_for_slug(&self, _app_slug: &str) -> anyhow::Result<Option<ConnectApp>> {
        Ok(None)
    }

    async fn create_connect_session(
        &self,
        _user_id: &MacroUserIdStr<'static>,
        _app: &ConnectApp,
    ) -> anyhow::Result<String> {
        anyhow::bail!("{MACRO_CONNECT_UNAVAILABLE}")
    }

    async fn is_connected(
        &self,
        _user_id: &MacroUserIdStr<'static>,
        _app_id: &str,
    ) -> anyhow::Result<bool> {
        Ok(false)
    }

    async fn delete_connection(
        &self,
        _user_id: &MacroUserIdStr<'static>,
        _app_id: &str,
    ) -> anyhow::Result<()> {
        anyhow::bail!("{MACRO_CONNECT_UNAVAILABLE}")
    }
}

/// What every Macro Connect operation answers here.
const MACRO_CONNECT_UNAVAILABLE: &str = "Macro Connect is not available on this deployment";

impl ConnectorCapabilities for ConnectionsClient {
    async fn tools(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> anyhow::Result<Vec<ConnectorTool>> {
        match self {
            Self::Pipedream(client) => client.tools(user_id, app_slug).await,
            Self::Composio(client) => client.tools(user_id, app_slug).await,
        }
    }
}

impl McpUpstream for ConnectionsClient {
    async fn upstream(&self, record: &PipedreamConnection) -> anyhow::Result<McpUpstreamCall> {
        match self {
            Self::Pipedream(client) => client.upstream(record).await,
            Self::Composio(client) => client.upstream(record).await,
        }
    }
}

impl McpConnection for ConnectionsClient {
    fn is_configured(&self) -> bool {
        match self {
            Self::Pipedream(client) => client.is_configured(),
            Self::Composio(client) => client.is_configured(),
        }
    }

    async fn connect(&self, record: &PipedreamConnection) -> anyhow::Result<McpServer> {
        match self {
            Self::Pipedream(client) => client.connect(record).await,
            Self::Composio(client) => client.connect(record).await,
        }
    }
}

impl ConnectedAppProxy for ConnectionsClient {
    async fn proxy(
        &self,
        connection: &PipedreamConnection,
        method: http::Method,
        url: &str,
        headers: &http::HeaderMap,
        body: Option<&serde_json::Value>,
        purpose: Option<ProxyPurpose>,
    ) -> anyhow::Result<ProxyResponse> {
        match self {
            Self::Pipedream(client) => {
                client
                    .proxy(connection, method, url, headers, body, purpose)
                    .await
            }
            Self::Composio(client) => {
                client
                    .proxy(connection, method, url, headers, body, purpose)
                    .await
            }
        }
    }

    async fn execute_tool(
        &self,
        connection: &PipedreamConnection,
        tool: &str,
        arguments: &serde_json::Value,
        purpose: ProxyPurpose,
    ) -> anyhow::Result<AppToolAnswer> {
        match self {
            Self::Pipedream(client) => {
                client
                    .execute_tool(connection, tool, arguments, purpose)
                    .await
            }
            Self::Composio(client) => {
                client
                    .execute_tool(connection, tool, arguments, purpose)
                    .await
            }
        }
    }
}

impl ActionMetadata for ConnectionsClient {
    async fn read_only(&self, app_slug: &str, action: &str) -> anyhow::Result<Option<bool>> {
        match self {
            // Pipedream's actions carry no read-only marking we read, so a
            // view-only share runs none of them.
            Self::Pipedream(_) => Ok(None),
            Self::Composio(client) => client.read_only(app_slug, action).await,
        }
    }
}
