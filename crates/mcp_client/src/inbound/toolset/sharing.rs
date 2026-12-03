//! AI tools that share one of the user's custom MCP servers with their
//! team, or stop sharing it. Only the server's owner can: both tools act on
//! the caller's own servers and nothing else. See the crate's `SECURITY.md`.

use std::sync::Arc;

use ai_toolset::{
    AsyncTool, AsyncToolCollection, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations,
    ToolCallError, ToolResult,
};
use async_trait::async_trait;
use chrono::Utc;
use macro_user_id::cowlike::CowLike;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::domain::models::{MacroUserIdStr, McpServerRecord, ShareGrantee, ShareMode};
use crate::domain::ports::{McpServerStore, ServerShares};
use crate::domain::service::sharing::{ShareError, SupportRoles, revoke_share, share_server};

#[cfg(test)]
mod test;

/// Whether a session's current turn has a person behind it. Object-safe
/// (`async_trait`) so the host wires the session records it keeps.
#[async_trait]
pub trait SessionTurns: Send + Sync + 'static {
    /// Whether the current turn of `session` (the server's own session id)
    /// is unattended: a routine's session, or a turn a person did not
    /// prompt. An error is treated as unattended.
    async fn unattended(&self, session: &str) -> Result<bool, String>;
}

/// What a host that cannot read session records wires: every session turn
/// counts as unattended, which is the safe side.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSessionTurns;

#[async_trait]
impl SessionTurns for NoSessionTurns {
    async fn unattended(&self, _: &str) -> Result<bool, String> {
        Ok(true)
    }
}

/// What the sharing tools need: the server store with its shares, the
/// platform's word on support roles, and who is behind a session turn.
pub struct McpServerSharingToolContext<Store> {
    /// The store, where the host wired it.
    pub store: Option<Arc<Store>>,
    /// Whether someone's platform membership is support.
    pub roles: Arc<dyn SupportRoles>,
    /// Whether a session's turn has a person behind it.
    pub turns: Arc<dyn SessionTurns>,
    /// The workspace app's origin, for the Settings link a host without a
    /// review card answers with ([`ShareMcpServerByLink`]).
    pub app_origin: Option<String>,
}

impl<Store> Clone for McpServerSharingToolContext<Store> {
    fn clone(&self) -> Self {
        Self {
            store: self.store.clone(),
            roles: self.roles.clone(),
            turns: self.turns.clone(),
            app_origin: self.app_origin.clone(),
        }
    }
}

impl<Store> McpServerSharingToolContext<Store> {
    /// A context whose tools share servers in `store`.
    pub fn wired(
        store: Arc<Store>,
        roles: Arc<dyn SupportRoles>,
        turns: Arc<dyn SessionTurns>,
    ) -> Self {
        Self {
            store: Some(store),
            roles,
            turns,
            app_origin: None,
        }
    }

    /// Answer Settings links under `origin`, the workspace app.
    #[must_use]
    pub fn with_app_origin(mut self, origin: impl Into<String>) -> Self {
        self.app_origin = Some(origin.into());
        self
    }

    /// A context with no server store: every tool call fails with a clear
    /// error.
    pub fn unwired() -> Self {
        Self {
            store: None,
            roles: Arc::new(pipedream_mcp::domain::ports::NoSupportRoles),
            turns: Arc::new(NoSessionTurns),
            app_origin: None,
        }
    }
}

/// The sharing tools for a host that reviews in the turn (agent sessions):
/// `ShareMcpServer` is a user tool, so a share is made only once the person
/// approves the exact call; the session's approval gate also always asks
/// for it (`agent_egress` `always_asks`). Presence is not approval: a
/// prompt must never be able to hand the owner's sign-in to the team.
pub fn mcp_server_sharing_review_toolset<Store>()
-> AsyncToolCollection<McpServerSharingToolContext<Store>>
where
    Store: McpServerStore + ServerShares,
    anyhow::Error: From<Store::Err>,
{
    AsyncToolCollection::new()
        .add_user_tool::<ShareMcpServer, McpServerSharingToolContext<Store>>()
        .add_tool::<UnshareMcpServer, McpServerSharingToolContext<Store>>()
}

/// The sharing tools for a host with no review card (chat, public MCP):
/// `ShareMcpServer` checks the request and answers a Settings link where
/// the person shares it themselves; nothing is shared. Ending a share only
/// takes access away, so it runs.
pub fn mcp_server_sharing_link_toolset<Store>()
-> AsyncToolCollection<McpServerSharingToolContext<Store>>
where
    Store: McpServerStore + ServerShares,
    anyhow::Error: From<Store::Err>,
{
    AsyncToolCollection::new()
        .add_tool::<ShareMcpServerByLink, McpServerSharingToolContext<Store>>()
        .add_tool::<UnshareMcpServer, McpServerSharingToolContext<Store>>()
}

/// Where a person shares their custom MCP servers, under the app origin.
pub const SHARING_SETTINGS_PATH: &str = "/app/settings/connections";

const NOT_AVAILABLE: &str = "Sharing MCP servers is not available here.";

fn refused(description: impl Into<String>) -> ToolCallError {
    let description = description.into();
    ToolCallError {
        internal_error: anyhow::anyhow!("{description}"),
        description,
    }
}

fn share_error(error: ShareError) -> ToolCallError {
    match error {
        ShareError::Internal(error) => ToolCallError {
            description: "The server could not be shared; try again.".to_owned(),
            internal_error: error,
        },
        error => refused(error.to_string()),
    }
}

fn store_of<Store>(
    context: &McpServerSharingToolContext<Store>,
) -> Result<&Arc<Store>, ToolCallError> {
    context.store.as_ref().ok_or_else(|| ToolCallError {
        description: NOT_AVAILABLE.to_owned(),
        internal_error: anyhow::anyhow!("MCP server store not wired into this host"),
    })
}

/// The caller's own server that `named` names: its URL exactly, or its
/// display name when only one of their servers has it.
async fn own_server<Store>(
    store: &Store,
    owner: &MacroUserIdStr<'static>,
    named: &str,
) -> Result<McpServerRecord, ToolCallError>
where
    Store: McpServerStore,
    anyhow::Error: From<Store::Err>,
{
    let servers = store.list(owner).await.map_err(|error| ToolCallError {
        description: "Your servers could not be read; try again.".to_owned(),
        internal_error: anyhow::Error::from(error),
    })?;
    let named = named.trim();
    if let Some(server) = servers.iter().find(|server| server.url == named) {
        return Ok(server.clone());
    }
    let mut by_name = servers
        .iter()
        .filter(|server| server.server_name.eq_ignore_ascii_case(named));
    match (by_name.next(), by_name.next()) {
        (Some(server), None) => Ok(server.clone()),
        (Some(_), Some(_)) => Err(refused(
            "More than one of your servers has that name; give its URL instead.",
        )),
        _ => Err(refused(
            "You have no custom MCP server with that name or URL. Only the person who added a server can share it.",
        )),
    }
}

/// Share one of the caller's custom MCP servers.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ShareMcpServer",
    description = "Share one of the current user's own custom MCP servers with their team, or with one teammate, so that person's AI can use the server's tools without adding it. Only the person who added the server can share it, and only with their own team. Calls made through a share run with the owner's sign-in to that server, so confirm with the user before sharing. Mode read_only (the default) allows only tools the server itself marks read-only; that relies on what the server says about each tool. Mode read_write allows every tool. Sharing again with the same person or team replaces the earlier share. A shared server works only while the teammate is present, not in routines or background runs."
)]
pub struct ShareMcpServer {
    /// The server to share.
    #[schemars(description = "The user's own server: its URL, or its display name.")]
    pub server: String,
    /// One teammate; the whole team when left out.
    #[schemars(
        description = "The user id of one teammate to share with (from ListTeamMembers). Leave out to share with the whole team."
    )]
    #[serde(default)]
    pub member: Option<String>,
    /// What the share allows.
    #[schemars(
        description = "read_only (default): only tools the server marks read-only. read_write: every tool."
    )]
    #[serde(default)]
    pub mode: Option<ShareMode>,
}

impl ToolAnnotated for ShareMcpServer {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::additive("Share MCP server");
}

/// Response from [`ShareMcpServer`].
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShareMcpServerResponse {
    /// The share's id, as UnshareMcpServer takes it.
    pub share_id: String,
    /// The server's display name.
    pub server_name: String,
    /// `team`, or the teammate's user id.
    pub shared_with: String,
    /// What the share allows.
    pub mode: ShareMode,
    /// What happened, to pass on.
    pub summary: String,
}

#[async_trait]
impl<Store> AsyncTool<McpServerSharingToolContext<Store>> for ShareMcpServer
where
    Store: McpServerStore + ServerShares,
    anyhow::Error: From<Store::Err>,
{
    type Output = ShareMcpServerResponse;

    #[tracing::instrument(skip_all, fields(user_id = %request_context.user_id), err)]
    async fn call(
        &self,
        service_context: ServiceContext<McpServerSharingToolContext<Store>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        let store = store_of(&service_context)?;
        // Sharing hands out the owner's access: a person has to be there.
        let attended = match &request_context.session {
            Some(session) => !service_context
                .turns
                .unattended(session)
                .await
                .unwrap_or(true),
            None => request_context.attended,
        };
        if !attended {
            return Err(refused(
                "Sharing a server needs you present. Nothing was shared; share it in a chat, or in Settings, Connections.",
            ));
        }
        let owner = &request_context.user_id;
        let server = own_server(store.as_ref(), owner, &self.server).await?;
        let grantee = match &self.member {
            None => ShareGrantee::Team,
            Some(member) => ShareGrantee::Member(
                MacroUserIdStr::parse_from_str(member)
                    .map(CowLike::into_owned)
                    .map_err(|_| refused("That is not a user id."))?,
            ),
        };
        let mode = self.mode.unwrap_or(ShareMode::ReadOnly);
        let share = share_server(
            store.as_ref(),
            service_context.roles.as_ref(),
            owner,
            &server.url,
            grantee,
            mode,
            Utc::now(),
        )
        .await
        .map_err(share_error)?;
        let shared_with = match &share.grantee {
            ShareGrantee::Team => "team".to_owned(),
            ShareGrantee::Member(member) => member.to_string(),
        };
        let name = &server.server_name;
        let summary = match mode {
            ShareMode::ReadOnly => format!(
                "Shared {name} to view only. View only relies on what this server says about each tool."
            ),
            ShareMode::ReadWrite => {
                format!("Shared {name}. They can use every tool, with your sign-in to it.")
            }
            // `share_server` refuses this mode for servers.
            ShareMode::RoutineDrafts => format!("Shared {name}."),
        };
        Ok(ShareMcpServerResponse {
            share_id: share.id.to_string(),
            server_name: server.server_name,
            shared_with,
            mode,
            summary,
        })
    }
}

/// `ShareMcpServer` on a host with no review card: the same arguments, the
/// same checks of whose server it is, and a Settings link instead of a
/// share. Nothing is shared.
#[derive(Debug, Clone, Deserialize)]
#[serde(transparent)]
pub struct ShareMcpServerByLink(pub ShareMcpServer);

impl JsonSchema for ShareMcpServerByLink {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        ShareMcpServer::schema_name()
    }
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        ShareMcpServer::json_schema(generator)
    }
}

/// The link changes nothing, so it reads as read-only to MCP clients.
impl ToolAnnotated for ShareMcpServerByLink {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Share MCP server");
}

/// Response from [`ShareMcpServerByLink`].
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShareMcpServerLinkResponse {
    /// Nothing was shared.
    pub shared: bool,
    /// The server's display name.
    pub server_name: String,
    /// The Settings page where the person shares it.
    pub link: String,
    /// What to tell the person.
    pub summary: String,
}

#[async_trait]
impl<Store> AsyncTool<McpServerSharingToolContext<Store>> for ShareMcpServerByLink
where
    Store: McpServerStore + ServerShares,
    anyhow::Error: From<Store::Err>,
{
    type Output = ShareMcpServerLinkResponse;

    #[tracing::instrument(skip_all, fields(user_id = %request_context.user_id), err)]
    async fn call(
        &self,
        service_context: ServiceContext<McpServerSharingToolContext<Store>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        let store = store_of(&service_context)?;
        let server = own_server(store.as_ref(), &request_context.user_id, &self.0.server).await?;
        if let Some(member) = &self.0.member {
            MacroUserIdStr::parse_from_str(member).map_err(|_| refused("That is not a user id."))?;
        }
        let origin = service_context
            .app_origin
            .as_deref()
            .ok_or_else(|| refused(NOT_AVAILABLE))?;
        let link = format!("{}{SHARING_SETTINGS_PATH}", origin.trim_end_matches('/'));
        let name = &server.server_name;
        let summary = format!(
            "Nothing was shared: sharing hands out the user's own sign-in, so they do it themselves. Give them this link, where they find {name} and choose Share: {link}"
        );
        Ok(ShareMcpServerLinkResponse {
            shared: false,
            server_name: server.server_name,
            link,
            summary,
        })
    }
}

/// Stop sharing one of the caller's custom MCP servers.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "UnshareMcpServer",
    description = "Stop sharing one of the current user's own custom MCP servers. Give the server (its URL or display name) and, to end one teammate's share only, that teammate's user id; with no member, every share of the server ends, the team's included. Access ends at once: the next call through an ended share is refused. Only the person who added the server can do this."
)]
pub struct UnshareMcpServer {
    /// The server to stop sharing.
    #[schemars(description = "The user's own server: its URL, or its display name.")]
    pub server: String,
    /// One teammate; every share of the server when left out.
    #[schemars(
        description = "The user id of one teammate whose share to end. Leave out to end every share of the server."
    )]
    #[serde(default)]
    pub member: Option<String>,
}

impl ToolAnnotated for UnshareMcpServer {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::destructive("Stop sharing MCP server");
}

/// Response from [`UnshareMcpServer`].
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UnshareMcpServerResponse {
    /// The server's display name.
    pub server_name: String,
    /// How many shares ended.
    pub ended: u32,
    /// What happened, to pass on.
    pub summary: String,
}

#[async_trait]
impl<Store> AsyncTool<McpServerSharingToolContext<Store>> for UnshareMcpServer
where
    Store: McpServerStore + ServerShares,
    anyhow::Error: From<Store::Err>,
{
    type Output = UnshareMcpServerResponse;

    #[tracing::instrument(skip_all, fields(user_id = %request_context.user_id), err)]
    async fn call(
        &self,
        service_context: ServiceContext<McpServerSharingToolContext<Store>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        let store = store_of(&service_context)?;
        let owner = &request_context.user_id;
        let server = own_server(store.as_ref(), owner, &self.server).await?;
        // Every live row, reaching or not: ending a share never depends on
        // whether it still reached anyone.
        let live = store
            .live_shares_by(owner)
            .await
            .map_err(|error| share_error(ShareError::Internal(error)))?;
        let mut ended = 0u32;
        for share in live {
            if share.server_url != server.url {
                continue;
            }
            let wanted = match (&self.member, &share.grantee) {
                (None, _) => true,
                (Some(member), ShareGrantee::Member(grantee)) => grantee.as_ref() == member,
                (Some(_), ShareGrantee::Team) => false,
            };
            if !wanted {
                continue;
            }
            match revoke_share(store.as_ref(), owner, share.id, Utc::now()).await {
                Ok(()) => ended += 1,
                // Ended by someone else in the meantime.
                Err(ShareError::NotFound) => {}
                Err(error) => return Err(share_error(error)),
            }
        }
        let name = &server.server_name;
        let summary = if ended == 0 {
            format!("{name} was not shared that way; nothing changed.")
        } else {
            format!("Stopped sharing {name}. Access through it has ended.")
        };
        Ok(UnshareMcpServerResponse {
            server_name: server.server_name,
            ended,
            summary,
        })
    }
}
