//! Custom MCP servers teammates shared, for the proxy.
//!
//! Every decision is `mcp_client`'s share gate (`authorize_server_use`);
//! this adapter finds the share a key names for the person acting, asks the
//! gate, and turns the owner's row into an upstream call with the same
//! helper a person's own server uses. The owner's token goes from the row
//! into the [`UpstreamCall`] and nowhere else.

use std::sync::Arc;

use macro_user_id::user_id::MacroUserIdStr;
use mcp_client::domain::models::{SharedServer, UseOutcome};
use mcp_client::domain::ports::McpServerStore;
use mcp_client::outbound::guarded_http::McpHttp;
use mcp_client::domain::service::sharing::{
    ServerShareGate, ServerUse, UseGrant, UseRefusal, use_record,
};

use crate::domain::error::EgressError;
use crate::domain::model::{McpResolution, SharedMcpServerKey, UpstreamCall};
use crate::domain::ports::{SessionAttendance, SharedCall, SharedCallRequest, SharedServers};
use crate::outbound::custom_mcp::upstream_for;

#[cfg(test)]
mod test;

/// Told to the agent when the owner's sign-in to the server has lapsed.
const OWNER_MUST_RECONNECT: &str = "The person who shared this server needs to reconnect it before it can be used. Tell the user so; nothing ran.";

/// [`SharedServers`] over the share gate and the server store.
pub struct SharedMcpServers<Servers> {
    gate: Arc<dyn ServerShareGate>,
    servers: Arc<Servers>,
    http: McpHttp,
    turns: Arc<dyn SessionAttendance>,
}

impl<Servers: McpServerStore> SharedMcpServers<Servers> {
    /// Build it over the gate, the store that refreshes grants (through
    /// `http`, the address-guarded clients), and the session records that
    /// say whether a person is present.
    pub fn new(
        gate: Arc<dyn ServerShareGate>,
        servers: Arc<Servers>,
        http: McpHttp,
        turns: Arc<dyn SessionAttendance>,
    ) -> Self {
        Self {
            gate,
            servers,
            http,
            turns,
        }
    }

    /// The server `key` names among the live shares reaching `user`.
    async fn shared(
        &self,
        user: &MacroUserIdStr<'static>,
        key: &SharedMcpServerKey,
    ) -> Result<Option<SharedServer>, EgressError> {
        Ok(self
            .gate
            .shared_with(user)
            .await
            .map_err(|error| {
                EgressError::Internal(rootcause::report!(
                    "could not list shared MCP servers: {error:?}"
                ))
            })?
            .into_iter()
            .find(|shared| shared.key() == *key))
    }
}

#[async_trait::async_trait]
impl<Servers: McpServerStore> SharedServers for SharedMcpServers<Servers> {
    #[tracing::instrument(skip_all, err, fields(%user, %key))]
    async fn listing(
        &self,
        user: &MacroUserIdStr<'static>,
        key: &SharedMcpServerKey,
    ) -> Result<Option<UpstreamCall>, EgressError> {
        let Some(shared) = self
            .shared(user, key)
            .await?
            .filter(|shared| !shared.hidden)
        else {
            return Ok(None);
        };
        Ok(match upstream_for(&shared.server, &self.http, &self.servers).await? {
            McpResolution::Connected(call) => Some(call),
            McpResolution::Unconnected(_) | McpResolution::Disconnected { .. } => None,
        })
    }

    #[tracing::instrument(skip_all, err, fields(principal = %call.principal, key = %call.key, tool = call.tool))]
    async fn authorize(
        &self,
        call: SharedCallRequest<'_>,
    ) -> Result<Result<SharedCall, String>, EgressError> {
        let Some(shared) = self.shared(call.principal, call.key).await? else {
            return Ok(Err(UseRefusal::NotShared.to_string()));
        };
        // Present, and the session's own record agrees a person is behind
        // the turn (a routine's session never is).
        let attended = call.present && !self.turns.unattended(call.session).await;
        let decision = self
            .gate
            .authorize(ServerUse {
                principal: call.principal,
                owner: &shared.server.user_id,
                server_url: &shared.server.url,
                tool: call.tool,
                read_only: call.read_only,
                attended,
            })
            .await;
        let (granted, use_id) = match decision {
            Ok(UseGrant::Shared { shared, use_id }) => (shared, use_id),
            // The shared route never serves a person their own server.
            Ok(UseGrant::Own(_)) => return Ok(Err(UseRefusal::NotShared.to_string())),
            Err(UseRefusal::NotRecorded) => return Ok(Err(UseRefusal::NotRecorded.to_string())),
            Err(refusal) => {
                self.gate
                    .record(use_record(
                        &shared,
                        call.principal,
                        call.tool,
                        call.read_only,
                        UseOutcome::Refused,
                    ))
                    .await;
                return Ok(Err(refusal.to_string()));
            }
        };
        // The row the gate just read, so a token rotated since is used.
        match upstream_for(&granted.server, &self.http, &self.servers).await {
            Ok(McpResolution::Connected(upstream)) => Ok(Ok(SharedCall { upstream, use_id })),
            Ok(McpResolution::Unconnected(_) | McpResolution::Disconnected { .. }) => {
                self.gate.finish(use_id, UseOutcome::Error).await;
                Ok(Err(OWNER_MUST_RECONNECT.to_owned()))
            }
            Err(error) => {
                self.gate.finish(use_id, UseOutcome::Error).await;
                Err(error)
            }
        }
    }

    async fn finish(&self, use_id: uuid::Uuid, succeeded: bool) {
        let outcome = if succeeded {
            UseOutcome::Ok
        } else {
            UseOutcome::Error
        };
        self.gate.finish(use_id, outcome).await;
    }
}
