//! Handing a sandbox its one secret, and telling opencode where to spend it.
//!
//! Three adapter concerns the domain has no business with: minting a token,
//! listing the owner's Pipedream-connected apps, and listing the owner's own
//! custom MCP servers - the last two need their rows.
//!
//! Both the minting and the hashing are `agent_egress`'s, not a second
//! implementation of either. The two ends of this token are written in
//! different crates and read months apart, and a hash computed differently at
//! each end reads at runtime as "every request from every sandbox is
//! unauthenticated".

use agent_egress::domain::model::{
    CustomMcpServerKey, CustomMcpServerListing, McpServerSlug, SessionOrigin, SessionToken,
};
use macro_user_id::user_id::MacroUserIdStr;
use mcp_client::domain::ports::McpServerStore;
use pipedream_mcp::domain::ports::{ConnectionStore, ConnectorOverlays};
use std::sync::Arc;

use crate::domain::error::{HarnessError, Result};
use crate::domain::model::{ProvisionedEgress, SandboxEgress};
use crate::domain::ports::SandboxEgressProvisioner;
use agent_session::domain::model::{AgentMcpServers, AgentSessionId};

#[cfg(test)]
mod test;

/// Mints session tokens and gathers the MCP servers a sandbox may dial.
pub struct EgressProvisioner<Connections, Servers> {
    connections: Arc<Connections>,
    custom_servers: Arc<Servers>,
    base_url: String,
    external_base_url: Option<String>,
    /// Where a sandbox the harness spawns off this network dials the egress
    /// (agent37: the public egress site). `None` keeps every sandbox on
    /// `base_url`, as for local Docker. `Err` when the configured address is
    /// unusable: such a sandbox is refused, never given another address.
    managed_sandbox_base_url: Option<std::result::Result<String, &'static str>>,
    /// Whether a managed sandbox reaches connected apps only through the
    /// connection tools; see
    /// [`Self::with_managed_sandbox_apps_through_connections`].
    managed_sandbox_apps_through_connections: bool,
    /// Custom MCP servers teammates shared with the owner, when that is on.
    shared_servers: Option<Arc<dyn mcp_client::domain::service::sharing::ServerShareGate>>,
}

impl<Connections, Servers> EgressProvisioner<Connections, Servers>
where
    Connections: ConnectionStore + ConnectorOverlays,
    Servers: McpServerStore,
{
    /// Build the provisioner over the Pipedream connection store, the custom
    /// MCP server store, and the egress proxy's public address.
    pub fn new(
        connections: Arc<Connections>,
        custom_servers: Arc<Servers>,
        base_url: impl Into<String>,
    ) -> Self {
        Self {
            connections,
            custom_servers,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            external_base_url: None,
            managed_sandbox_base_url: None,
            managed_sandbox_apps_through_connections: false,
            shared_servers: None,
        }
    }

    /// The egress address a managed sandbox (a token minted
    /// [`SessionOrigin::ManagedSandbox`]) is given, for a provider whose
    /// sandboxes run off this network. Every other token, and every sandbox
    /// with `None`, keeps the in-network address. Configuration only: never a
    /// value a request or a stored row can set.
    ///
    /// The address must be an https URL with a host: the sandbox sends its
    /// session token there on every call. Anything else (unset, http, no
    /// scheme) refuses every managed sandbox's egress with a plain reason.
    pub fn with_managed_sandbox_base_url(mut self, url: Option<String>) -> Self {
        self.managed_sandbox_base_url = url.map(|url| {
            let url = url.trim().trim_end_matches('/').to_owned();
            match url::Url::parse(&url) {
                Ok(parsed) if parsed.scheme() == "https" && parsed.host_str().is_some() => Ok(url),
                _ if url.is_empty() => Err(
                    "EXTERNAL_EGRESS_BASE_URL is not set; a remote sandbox has no egress address",
                ),
                _ => Err("EXTERNAL_EGRESS_BASE_URL must be an https URL for a remote sandbox"),
            }
        });
        self
    }

    /// The egress address a sandbox holding a token of `origin` dials.
    fn sandbox_base_url(&self, origin: SessionOrigin) -> Result<String> {
        match (&self.managed_sandbox_base_url, origin) {
            (Some(Ok(url)), SessionOrigin::ManagedSandbox) => Ok(url.clone()),
            (Some(Err(reason)), SessionOrigin::ManagedSandbox) => {
                Err(HarnessError::Egress(rootcause::report!("{reason}")))
            }
            _ => Ok(self.base_url.clone()),
        }
    }

    /// Give a managed sandbox (a token minted
    /// [`SessionOrigin::ManagedSandbox`]) no connected-app servers, when
    /// `through_connections` is true: each app's full tool listing would go
    /// into the coder's prompt (a GitHub toolkit alone runs to hundreds of
    /// schemas). It reaches the same apps through Macro's connection tools
    /// (`DescribeConnection`, `ReadConnection`, `CallConnection`), which its
    /// direct tools find with `SearchTools`, under the same approvals. The
    /// owner's custom MCP servers and the ones teammates shared with them are
    /// still handed to it as their own servers, with every custom-server,
    /// share-gate and outward-card rule of the egress. The composition root
    /// passes whether the coder's `macro` server is direct. Every other token
    /// keeps its servers.
    pub fn with_managed_sandbox_apps_through_connections(
        mut self,
        through_connections: bool,
    ) -> Self {
        self.managed_sandbox_apps_through_connections = through_connections;
        self
    }

    /// The connected apps and custom servers a sandbox holding a token of
    /// `origin` is handed as MCP servers.
    async fn sandbox_servers(
        &self,
        owner: &MacroUserIdStr<'static>,
        selection: &AgentMcpServers,
        origin: SessionOrigin,
    ) -> Result<(Vec<McpServerSlug>, Vec<CustomMcpServerListing>)> {
        if self.managed_sandbox_apps_through_connections && origin == SessionOrigin::ManagedSandbox {
            let (_apps, custom) = self.advertised_all(owner, selection).await?;
            return Ok((Vec::new(), custom));
        }
        self.advertised_all(owner, selection).await
    }

    /// Also advertise the custom MCP servers teammates shared with the
    /// owner, on the proxy's shared route. Advertising grants nothing: every
    /// call there passes the share gate, which refuses a routine or any
    /// other turn the owner is not present for.
    pub fn with_shared_servers(
        mut self,
        gate: Arc<dyn mcp_client::domain::service::sharing::ServerShareGate>,
    ) -> Self {
        self.shared_servers = Some(gate);
        self
    }

    /// The servers shared with `owner` that they did not hide, as listings
    /// on the shared route. Sharing that cannot be read degrades to the
    /// owner's own servers.
    async fn shared_listings(
        &self,
        owner: &MacroUserIdStr<'static>,
    ) -> Vec<CustomMcpServerListing> {
        let Some(gate) = &self.shared_servers else {
            return Vec::new();
        };
        gate.shared_with(owner)
            .await
            .inspect_err(|error| tracing::warn!(?error, "could not list shared MCP servers"))
            .unwrap_or_default()
            .into_iter()
            .filter(|shared| !shared.hidden)
            .filter_map(|shared| {
                Some(CustomMcpServerListing {
                    key: CustomMcpServerKey::parse(shared.key().as_str())?,
                    name: shared.namespace(),
                    shared: true,
                })
            })
            .collect()
    }

    /// Override only the address advertised to external runtimes, such as host macrod in a local stack.
    pub fn with_external_base_url(mut self, url: Option<String>) -> Self {
        self.external_base_url = url.map(|url| url.trim_end_matches('/').to_owned());
        self
    }

    /// The connected apps and custom servers a session with `selection` is
    /// given: the agent author's explicit list, or every app the owner
    /// connected. Code executions read this too, so a program reaches exactly
    /// the apps its agent was given.
    // Both runtime hosts use mcp_select's provider policy. This adapter only
    // loads owner-scoped rows and converts the result to proxy addresses.
    pub async fn advertised_all(
        &self,
        owner: &MacroUserIdStr<'static>,
        selection: &AgentMcpServers,
    ) -> Result<(Vec<McpServerSlug>, Vec<CustomMcpServerListing>)> {
        let native = self.custom_servers.list(owner).await.map_err(|error| {
            HarnessError::Egress(rootcause::report!(
                "could not list custom MCP servers: {error:?}"
            ))
        })?;
        // Selected-agent permissions are unchanged: advertise the author's
        // explicit list and never add the owner's other private servers to
        // it. An overlaid app the owner connected natively is advertised as
        // that server; unconnected, its slug stays so a call asks to connect.
        if let AgentMcpServers::Selected { servers } = selection {
            let overlays = self.connections.overlays().await.map_err(|error| {
                HarnessError::Egress(rootcause::report!("could not list MCP overlays: {error:?}"))
            })?;
            let mut slugs = Vec::new();
            let mut custom = Vec::new();
            for server in servers {
                let connected = overlays
                    .iter()
                    .find(|overlay| overlay.app_slug == server.app_slug)
                    .and_then(|overlay| mcp_select::overlay_connection(&native, overlay));
                match connected {
                    Some(record) => custom.push(CustomMcpServerListing {
                        key: CustomMcpServerKey::for_url(&record.url),
                        name: record.server_name.clone(),
                        shared: false,
                    }),
                    None => slugs.extend(McpServerSlug::parse(&server.app_slug)),
                }
            }
            return Ok((slugs, custom));
        }
        let pipedream = self.connections.list(owner).await.map_err(|error| {
            HarnessError::Egress(rootcause::report!(
                "could not list Pipedream connections: {error:?}"
            ))
        })?;
        let (native, pipedream) = mcp_select::select_connections(native, pipedream);
        // The owner's own servers first, then the ones shared with them:
        // a shared server never takes an own server's name.
        let mut custom: Vec<CustomMcpServerListing> = native
            .into_iter()
            .map(|r| CustomMcpServerListing {
                key: CustomMcpServerKey::for_url(&r.url),
                name: r.server_name,
                shared: false,
            })
            .collect();
        custom.extend(self.shared_listings(owner).await);
        Ok((
            pipedream
                .into_iter()
                .filter_map(|r| McpServerSlug::parse(&r.app_slug))
                .collect(),
            custom,
        ))
    }
}

impl<Connections, Servers> SandboxEgressProvisioner for EgressProvisioner<Connections, Servers>
where
    Connections: ConnectionStore + ConnectorOverlays,
    Servers: McpServerStore,
{
    fn external_mcp_servers(
        &self,
        egress: &SandboxEgress,
    ) -> Vec<agent_client_protocol::schema::v1::McpServer> {
        let mut external = egress.clone();
        if let Some(url) = &self.external_base_url {
            external.base_url = url.clone();
        }
        external.acp_servers()
    }

    #[tracing::instrument(err, skip(self), fields(%session, %owner))]
    async fn provision(
        &self,
        session: AgentSessionId,
        owner: &MacroUserIdStr<'static>,
        selection: &AgentMcpServers,
        origin: SessionOrigin,
    ) -> Result<ProvisionedEgress> {
        let token = SessionToken::mint_for(origin);
        let (mcp_servers, custom_servers) = self.sandbox_servers(owner, selection, origin).await?;

        Ok(ProvisionedEgress {
            session_token_hash: token.hash(),
            sandbox: SandboxEgress {
                base_url: self.sandbox_base_url(origin)?,
                session_token: token.as_str().to_owned(),
                mcp_servers,
                custom_servers,
                // The opener clears it for a session with nothing to clone.
                clones_workspace: true,
            },
        })
    }

    #[tracing::instrument(err, skip(self, session_token), fields(%owner))]
    async fn restore(
        &self,
        owner: &MacroUserIdStr<'static>,
        session_token: String,
        selection: &AgentMcpServers,
    ) -> Result<SandboxEgress> {
        // The token says what it was minted for: the same address and
        // servers provision gave.
        let origin = SessionToken::new(session_token.as_str()).origin();
        let (mcp_servers, custom_servers) = self.sandbox_servers(owner, selection, origin).await?;
        Ok(SandboxEgress {
            base_url: self.sandbox_base_url(origin)?,
            session_token,
            mcp_servers,
            custom_servers,
            // Only the advertised servers are read from a restored
            // environment; the sandbox already has its working folder.
            clones_workspace: true,
        })
    }
}
