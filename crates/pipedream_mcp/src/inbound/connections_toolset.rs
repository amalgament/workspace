//! Tools to see, connect and disconnect the caller's own connected apps, on
//! every host. A tool never connects an app or takes a credential: it hands
//! back a link to a workspace page where the person finishes it signed in.

use std::sync::Arc;

use ai_toolset::{
    AsyncTool, AsyncToolCollection, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations,
    ToolCallError, ToolResult,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::axum_router::PipedreamDisconnectedHook;
use crate::domain::models::ConnectionPurpose;
use crate::domain::ports::{ConnectionIntents, ConnectionStore, MacroConnect, PipedreamConnect};
use crate::domain::service::intents::{
    ConnectionToolError, Disconnect, disconnect_with_code, ensure_connectable, start_connection,
};

/// The workspace page that finishes a tool's connect, under the app origin.
pub const CONNECT_PAGE_PATH: &str = "/app/connect/";

/// What the connection tools need: the caller's connections and intents,
/// the provider (to delete a disconnected account), where the workspace
/// app lives, and what the host does after a disconnect.
pub struct ConnectionToolContext<S, P> {
    /// Connections, their purposes and intents.
    pub store: Arc<S>,
    /// The connections provider; `None` where none is configured.
    pub provider: Option<Arc<P>>,
    /// The workspace app's origin, for the connect page link.
    pub app_origin: String,
    /// Run after a disconnect, as the HTTP route runs it.
    pub on_disconnected: Option<PipedreamDisconnectedHook>,
    /// Custom MCP server shares to list; `None` where custom servers are
    /// not available.
    pub custom_servers: Option<Arc<dyn crate::domain::ports::CustomServerShares>>,
}

impl<S, P> Clone for ConnectionToolContext<S, P> {
    fn clone(&self) -> Self {
        Self {
            store: self.store.clone(),
            provider: self.provider.clone(),
            app_origin: self.app_origin.clone(),
            on_disconnected: self.on_disconnected.clone(),
            custom_servers: self.custom_servers.clone(),
        }
    }
}

impl<S, P> ConnectionToolContext<S, P> {
    /// Also list custom MCP server shares.
    pub fn with_custom_servers(
        mut self,
        servers: Arc<dyn crate::domain::ports::CustomServerShares>,
    ) -> Self {
        self.custom_servers = Some(servers);
        self
    }
}

/// The connection tools.
pub fn connections_toolset<S, P>() -> AsyncToolCollection<ConnectionToolContext<S, P>>
where
    S: ConnectionStore + ConnectionIntents,
    P: PipedreamConnect + MacroConnect,
    anyhow::Error: From<S::Err>,
{
    AsyncToolCollection::new()
        .add_tool::<ListConnections, ConnectionToolContext<S, P>>()
        .add_tool::<StartConnection, ConnectionToolContext<S, P>>()
        .add_tool::<DisconnectConnection, ConnectionToolContext<S, P>>()
}

fn tool_error(error: ConnectionToolError) -> ToolCallError {
    ToolCallError {
        description: error.to_string(),
        internal_error: anyhow::anyhow!(error.to_string()),
    }
}

fn internal(error: impl Into<anyhow::Error>) -> ToolCallError {
    let error = error.into();
    ToolCallError {
        description: "the connections could not be read; try again".into(),
        internal_error: error,
    }
}

/// List the caller's connected apps.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(
    title = "ListConnections",
    description = "List the apps the user has connected to the workspace (for example HubSpot, Notion, Linear), with whether each is on and its purpose: kept connected, or connected once to import (disconnected automatically a day after its import finishes cleanly). Also lists apps disconnected after their import, with a note to pass on: the app may still list the authorization in its own settings until the user removes it there. Where custom MCP servers are available, also lists the user's own custom servers they share (with whom, and view only or can make changes) and custom servers teammates shared with them (shared by whom, and the mode); calls through a shared server run with its owner's sign-in. Otherwise only the user's own connections. Use before importing, to see whether an app still needs connecting."
)]
pub struct ListConnections {}

/// The caller's connected apps.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ListedConnections {
    /// Each connected app.
    pub connections: Vec<ListedConnection>,
    /// Apps connected once to import and disconnected after a clean
    /// import, in the last 90 days, not connected again since.
    pub disconnected_after_import: Vec<DisconnectedApp>,
    /// Custom MCP server shares: the user's own servers they share, and
    /// servers teammates shared with them. Empty where custom servers are
    /// not available.
    pub custom_server_shares: crate::domain::models::ListedServerShares,
}

/// An app disconnected after its import.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DisconnectedApp {
    /// The app's slug.
    pub app: String,
    /// Its display name.
    pub name: String,
    /// When it was disconnected.
    pub disconnected_at: DateTime<Utc>,
    /// What to tell the user.
    pub note: String,
}

/// One connected app.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ListedConnection {
    /// The app's slug, as StartConnection and DisconnectConnection take it.
    pub app: String,
    /// Its display name.
    pub name: String,
    /// Whether its tools are on.
    pub enabled: bool,
    /// Kept connected, or connected once to import.
    pub purpose: ConnectionPurpose,
}

impl ToolAnnotated for ListConnections {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("List connected apps");
}

#[async_trait]
impl<S, P> AsyncTool<ConnectionToolContext<S, P>> for ListConnections
where
    S: ConnectionStore + ConnectionIntents,
    P: PipedreamConnect,
    anyhow::Error: From<S::Err>,
{
    type Output = ListedConnections;

    #[tracing::instrument(skip_all, err)]
    async fn call(
        &self,
        context: ServiceContext<ConnectionToolContext<S, P>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let connections = context
            .store
            .list(&request.user_id)
            .await
            .map_err(|error| internal(anyhow::Error::from(error)))?;
        let purposes = context
            .store
            .purposes(&request.user_id)
            .await
            .map_err(internal)?;
        // Names and slugs only: never an account id or an account's email.
        let connections = connections
            .into_iter()
            .map(|connection| ListedConnection {
                purpose: purposes
                    .get(&connection.app_slug)
                    .copied()
                    .unwrap_or(ConnectionPurpose::Keep),
                app: connection.app_slug,
                name: connection.server_name,
                enabled: connection.enabled,
            })
            .collect();
        let disconnected_after_import = context
            .store
            .disconnected_after_import(&request.user_id)
            .await
            .map_err(internal)?
            .into_iter()
            .map(|gone| DisconnectedApp {
                note: disconnected_after_import_note(&gone.server_name),
                app: gone.app_slug,
                name: gone.server_name,
                disconnected_at: gone.disconnected_at,
            })
            .collect();
        let custom_server_shares = match &context.custom_servers {
            Some(servers) => servers.listed(&request.user_id).await.map_err(internal)?,
            None => Default::default(),
        };
        Ok(ListedConnections {
            connections,
            disconnected_after_import,
            custom_server_shares,
        })
    }
}

/// Start connecting an app: a link the user opens to finish it.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(
    title = "StartConnection",
    description = "Start connecting an app (for example Google Drive, Gmail, Outlook, HubSpot or Slack) to the workspace. Returns a link for the user to open: a workspace page, signed in as them, shows the app and the purpose (which they may change) and then sends them to the app to approve access. Nothing is connected until they do. Never ask the user for a password, API key or token; this link is the only way to connect. Use purpose one_time_import when the app is connected only to import its data (it is disconnected automatically a day after its import finishes cleanly; a failed or cancelled import keeps it so the import can be retried), and keep for an app the user wants to stay connected. Give the user the link with one plain sentence on what connecting enables."
)]
pub struct StartConnection {
    /// The app's slug, for example hubspot, notion or linear.
    pub app: String,
    /// Kept connected, or connected once to import.
    pub purpose: ConnectionPurpose,
}

/// The link that finishes a connect.
#[derive(Debug, Serialize, JsonSchema)]
pub struct StartedConnection {
    /// The page the user opens, signed in, to connect the app.
    pub link: String,
    /// When the link stops working.
    pub expires_at: DateTime<Utc>,
}

impl ToolAnnotated for StartConnection {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::additive("Start connecting an app").without_idempotent();
}

#[async_trait]
impl<S, P> AsyncTool<ConnectionToolContext<S, P>> for StartConnection
where
    S: ConnectionStore + ConnectionIntents,
    P: PipedreamConnect,
    anyhow::Error: From<S::Err>,
{
    type Output = StartedConnection;

    #[tracing::instrument(skip_all, err)]
    async fn call(
        &self,
        context: ServiceContext<ConnectionToolContext<S, P>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        // An app the provider cannot connect gets plain words now, not a
        // link to a page that can only fail.
        if let Some(provider) = &context.provider {
            ensure_connectable(provider.as_ref(), &self.app)
                .await
                .map_err(tool_error)?;
        }
        let intent = start_connection(
            context.store.as_ref(),
            &request.user_id,
            &self.app,
            self.purpose,
            Utc::now(),
        )
        .await
        .map_err(tool_error)?;
        Ok(StartedConnection {
            link: format!(
                "{}{CONNECT_PAGE_PATH}{}",
                context.app_origin.trim_end_matches('/'),
                intent.id
            ),
            expires_at: intent.expires_at,
        })
    }
}

/// Disconnect an app, in two calls: the second names the first's code.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(
    title = "DisconnectConnection",
    description = "Disconnect one of the user's connected apps. Takes two calls. Call first without confirmation_code: nothing is disconnected yet; you get a code. Tell the user which app would be disconnected and ask them to confirm; only after they say yes, call again with the same app and that confirmation_code (valid 5 minutes). Disconnecting stops the workspace's access; the app may still list the authorization on its own side until the user removes it there. The user can reconnect any time."
)]
pub struct DisconnectConnection {
    /// The app's slug, as ListConnections shows it.
    pub app: String,
    /// The code the first call answered; leave it out on the first call.
    #[serde(default)]
    pub confirmation_code: Option<String>,
}

/// Where a disconnect stands.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DisconnectOutcome {
    /// Nothing happened yet: ask the user, then call again with the code.
    NeedsConfirmation {
        /// The app that would be disconnected.
        app: String,
        /// The code the second call names.
        confirmation_code: String,
        /// When the code stops working.
        expires_at: DateTime<Utc>,
    },
    /// Disconnected.
    Disconnected {
        /// The app.
        app: String,
        /// What to tell the user.
        note: String,
    },
}

impl ToolAnnotated for DisconnectConnection {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::destructive("Disconnect an app");
}

/// What to tell the user about an app disconnected after its import.
pub fn disconnected_after_import_note(name: &str) -> String {
    format!(
        "Disconnected after import: {name} was connected once to import, and the import finished, so the workspace disconnected it. {name} may still list the authorization in its own settings (connected or authorized apps); remove it there to revoke access completely. You can reconnect any time."
    )
}

/// What to tell the user once an app is disconnected.
pub fn disconnected_note(name: &str) -> String {
    format!(
        "{name} is disconnected; the workspace can no longer reach it. {name} may still list the authorization in its own settings (connected or authorized apps) until you remove it there. You can reconnect any time."
    )
}

#[async_trait]
impl<S, P> AsyncTool<ConnectionToolContext<S, P>> for DisconnectConnection
where
    S: ConnectionStore + ConnectionIntents,
    P: PipedreamConnect + MacroConnect,
    anyhow::Error: From<S::Err>,
{
    type Output = DisconnectOutcome;

    #[tracing::instrument(skip_all, err)]
    async fn call(
        &self,
        context: ServiceContext<ConnectionToolContext<S, P>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let provider = context.provider.as_ref().ok_or_else(|| ToolCallError {
            description: "connected apps are not available here".into(),
            internal_error: anyhow::anyhow!("no connections provider configured"),
        })?;
        let code = match self.confirmation_code.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(text) => {
                Some(Uuid::parse_str(text).map_err(|_| tool_error(ConnectionToolError::BadCode))?)
            }
        };
        let outcome = disconnect_with_code(
            context.store.as_ref(),
            provider.as_ref(),
            context.store.as_ref(),
            &request.user_id,
            &self.app,
            code,
            Utc::now(),
        )
        .await
        .map_err(tool_error)?;
        Ok(match outcome {
            Disconnect::Confirm { code, expires_at } => DisconnectOutcome::NeedsConfirmation {
                app: self.app.trim().to_ascii_lowercase(),
                confirmation_code: code.to_string(),
                expires_at,
            },
            Disconnect::Done(connection) => {
                let note = disconnected_note(&connection.server_name);
                let app = connection.app_slug.clone();
                if let Some(hook) = &context.on_disconnected {
                    hook(connection).await;
                }
                DisconnectOutcome::Disconnected { app, note }
            }
        })
    }
}
