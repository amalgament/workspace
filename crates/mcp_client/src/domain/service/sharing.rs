//! Shared custom MCP servers: who may share a server, with whom, and whether
//! a given call through a share may run. The rules are here, once; the store
//! only reads and writes rows. See the crate's `SECURITY.md`.
//!
//! [`authorize_server_use`] is the one decision for "may principal P call
//! tool T on owner O's server". Chat calls it on every tool call (through
//! [`ServerShareGate`]), and the session proxy calls the same gate. It is
//! the connected-app rule set (`pipedream_mcp`'s `sharing`) applied to a
//! server the owner added by URL, with the same limits and outcomes.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
pub use pipedream_mcp::domain::ports::SupportRoles;
pub use pipedream_mcp::domain::service::sharing::{
    USE_LOG_LIMIT, USE_RETENTION_DAYS, limits, within_limits,
};
use uuid::Uuid;

use crate::domain::models::{
    MacroUserIdStr, McpServerRecord, ServerShare, ServerShareUse, ShareGrantee, ShareMode,
    SharedServer, SharedServerKey, TeamMembership, UseOutcome,
};
use crate::domain::ports::{McpServerStore, ServerShares};

#[cfg(test)]
mod test;

/// Why a share could not be made or revoked.
#[derive(Debug, thiserror::Error)]
pub enum ShareError {
    /// The owner has no server at that URL.
    #[error("you have not added this server")]
    NotAdded,
    /// The owner is on no team, so there is no one to share with.
    #[error("you can share a server only with your team")]
    NoTeam,
    /// A staff support seat uses its own accounts and never shares into the
    /// team it supports, nor receives shares there.
    #[error("support seats cannot share servers or receive shared ones")]
    StaffSeat,
    /// The grantee is not on the owner's team.
    #[error("that person is not on your team")]
    NotTeamMember,
    /// A person cannot share with themselves.
    #[error("you already have this server")]
    Yourself,
    /// A server is shared to view only or to make changes; routine draft
    /// grants are for connected mailbox apps only.
    #[error("a server can be shared to view only or to make changes")]
    ModeNotForServers,
    /// No live grant of the owner's has that id, or no shared server has
    /// that key.
    #[error("not found")]
    NotFound,
    /// Whether someone is a support seat could not be checked; sharing
    /// refuses rather than guess.
    #[error("sharing could not be checked right now; try again shortly")]
    Unavailable(#[source] anyhow::Error),
    /// Anything else.
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

/// One proposed use: may `principal` call `tool` on `owner`'s server at
/// `server_url`?
#[derive(Clone, Copy, Debug)]
pub struct ServerUse<'a> {
    /// Who is asking (the person the AI acts for).
    pub principal: &'a MacroUserIdStr<'static>,
    /// The server's owner.
    pub owner: &'a MacroUserIdStr<'static>,
    /// The server's URL, as the owner's row holds it.
    pub server_url: &'a str,
    /// The server's tool to call.
    pub tool: &'a str,
    /// Whether the server marks the tool read-only
    /// ([`marked_read_only`]). The server is not ours: this is its word.
    pub read_only: bool,
    /// Whether a person is driving the call: their chat turn, or a session
    /// turn they prompted. A routine or other background run is not.
    pub attended: bool,
}

/// A use that may run, and with whose row. `Debug` names the kind only:
/// the rows carry stored tokens.
#[derive(Clone)]
pub enum UseGrant {
    /// The principal's own server.
    Own(McpServerRecord),
    /// Someone else's server through a share: the call runs with the token
    /// on `shared.server`, the owner's row.
    Shared {
        /// The share and the owner's server.
        shared: SharedServer,
        /// The use recorded as pending before the call is sent, counted
        /// toward the share's limits; the caller sets its outcome.
        use_id: Uuid,
    },
}

impl std::fmt::Debug for UseGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Own(_) => f.write_str("Own"),
            Self::Shared { shared, use_id } => f
                .debug_struct("Shared")
                .field("shared", shared)
                .field("use_id", use_id)
                .finish(),
        }
    }
}

/// Why a use may not run. The messages are shown to the person (through
/// their AI); none of them reveal anything the person could not see.
#[derive(Debug, thiserror::Error)]
pub enum UseRefusal {
    /// The principal's own server is gone or turned off.
    #[error("this server is not connected")]
    NotConnected,
    /// No live share reaches the principal (never made, revoked, a team
    /// left, the server removed or turned off).
    #[error("this server is no longer shared with you")]
    NotShared,
    /// The share is view-only and the server does not mark the tool
    /// read-only.
    #[error("this server is shared with you to view only, and {0} may make changes")]
    ReadOnly(String),
    /// Nobody is driving the run. A shared server runs only while its
    /// grantee is present, like a shared app.
    #[error(
        "a shared server can be used only while you are present, not in a routine or background run; add the server yourself to use it there"
    )]
    Unattended,
    /// The share used up one of its limits ([`limits`]).
    #[error("This shared server has reached its limit for now.")]
    Limit,
    /// The call could not be recorded, so it was not sent.
    #[error("this call could not be recorded, so it was not sent; try again shortly")]
    NotRecorded,
    /// The decision could not be made; nothing ran.
    #[error("sharing could not be checked right now; try again shortly")]
    Unavailable(#[source] anyhow::Error),
}

/// Whether `tool` is one its server marks read-only: `readOnlyHint` set and
/// `destructiveHint` not. No annotation counts as a write. The server is
/// not ours and its annotations are its own word; a view-only share relies
/// on them.
pub fn marked_read_only(tool: &rmcp::model::Tool) -> bool {
    tool.annotations.as_ref().is_some_and(|annotations| {
        annotations.read_only_hint == Some(true) && annotations.destructive_hint != Some(true)
    })
}

/// `user`'s team, with `staff_seat` also set when the platform answers
/// their membership is support (a converted membership has no seat row).
/// The platform is asked only for someone on a team; its error is the
/// caller's error, so every use of this fails closed.
async fn team_member<S: ServerShares>(
    store: &S,
    roles: &dyn SupportRoles,
    user: &MacroUserIdStr<'static>,
) -> anyhow::Result<Option<TeamMembership>> {
    let Some(mut membership) = store.membership(user).await? else {
        return Ok(None);
    };
    if !membership.staff_seat {
        membership.staff_seat = roles.is_support(user).await?;
    }
    Ok(Some(membership))
}

/// Whether a share made to `team_id` may reach a person with `membership`.
fn reaches(membership: &TeamMembership, team_id: Uuid) -> bool {
    membership.team_id == team_id && !membership.staff_seat
}

async fn load<S>(
    store: &S,
    owner: &MacroUserIdStr<'static>,
    server_url: &str,
) -> anyhow::Result<Option<McpServerRecord>>
where
    S: McpServerStore,
    anyhow::Error: From<S::Err>,
{
    Ok(store.load(owner, server_url).await?)
}

/// Share `owner`'s server at `server_url` with `grantee` at `mode`,
/// replacing a live grant to the same grantee.
#[tracing::instrument(skip(store, roles, server_url), err, fields(owner = %owner))]
pub async fn share_server<S>(
    store: &S,
    roles: &dyn SupportRoles,
    owner: &MacroUserIdStr<'static>,
    server_url: &str,
    grantee: ShareGrantee,
    mode: ShareMode,
    now: DateTime<Utc>,
) -> Result<ServerShare, ShareError>
where
    S: McpServerStore + ServerShares,
    anyhow::Error: From<S::Err>,
{
    if !mode.reaches_people() {
        return Err(ShareError::ModeNotForServers);
    }
    load(store, owner, server_url)
        .await?
        .ok_or(ShareError::NotAdded)?;
    let team = team_member(store, roles, owner)
        .await
        .map_err(ShareError::Unavailable)?
        .ok_or(ShareError::NoTeam)?;
    if team.staff_seat {
        return Err(ShareError::StaffSeat);
    }
    if let ShareGrantee::Member(member) = &grantee {
        if member == owner {
            return Err(ShareError::Yourself);
        }
        let theirs = team_member(store, roles, member)
            .await
            .map_err(ShareError::Unavailable)?
            .filter(|theirs| theirs.team_id == team.team_id)
            .ok_or(ShareError::NotTeamMember)?;
        if theirs.staff_seat {
            return Err(ShareError::StaffSeat);
        }
    }
    let share = ServerShare {
        id: Uuid::now_v7(),
        owner_id: owner.clone(),
        server_url: server_url.to_owned(),
        team_id: team.team_id,
        grantee,
        mode,
        granted_by: owner.clone(),
        created_at: now,
        revoked_at: None,
    };
    store.insert_share(&share).await?;
    Ok(share)
}

/// Revoke `owner`'s grant `share_id`. Only the owner revokes; anyone else's
/// id is not found.
#[tracing::instrument(skip(store), err, fields(owner = %owner))]
pub async fn revoke_share<S: ServerShares>(
    store: &S,
    owner: &MacroUserIdStr<'static>,
    share_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), ShareError> {
    if store.revoke_share(owner, share_id, now).await? {
        Ok(())
    } else {
        Err(ShareError::NotFound)
    }
}

/// The live grants on `owner`'s servers that still reach someone: the
/// server still there and on, the owner's current team, and a member
/// grantee still on it. `server_url` narrows it to one server.
#[tracing::instrument(skip(store, roles, server_url), err, fields(owner = %owner))]
pub async fn server_shares<S>(
    store: &S,
    roles: &dyn SupportRoles,
    owner: &MacroUserIdStr<'static>,
    server_url: Option<&str>,
) -> anyhow::Result<Vec<ServerShare>>
where
    S: McpServerStore + ServerShares,
    anyhow::Error: From<S::Err>,
{
    let Some(team) = store.membership(owner).await? else {
        return Ok(Vec::new());
    };
    let servers: Vec<String> = store
        .list(owner)
        .await?
        .into_iter()
        .filter(|server| server.enabled)
        .map(|server| server.url)
        .collect();
    let mut reaching = Vec::new();
    for share in store.live_shares_by(owner).await? {
        if share.team_id != team.team_id
            || !servers.contains(&share.server_url)
            || server_url.is_some_and(|url| url != share.server_url)
        {
            continue;
        }
        if let ShareGrantee::Member(member) = &share.grantee {
            let theirs = team_member(store, roles, member).await?;
            if !theirs.is_some_and(|theirs| reaches(&theirs, share.team_id)) {
                continue;
            }
        }
        reaching.push(share);
    }
    Ok(reaching)
}

/// Every share reaching `grantee` that may be used now, one per owner and
/// server (the most permissive). Each is checked against the owner's
/// current team and live, enabled server row.
async fn usable_shares<S>(
    store: &S,
    roles: &dyn SupportRoles,
    grantee: &MacroUserIdStr<'static>,
) -> anyhow::Result<Vec<SharedServer>>
where
    S: McpServerStore + ServerShares,
    anyhow::Error: From<S::Err>,
{
    let Some(team) = team_member(store, roles, grantee).await? else {
        return Ok(Vec::new());
    };
    if team.staff_seat {
        return Ok(Vec::new());
    }
    let mut owners: HashMap<String, Option<TeamMembership>> = HashMap::new();
    let mut usable: Vec<SharedServer> = Vec::new();
    for share in store.live_shares_reaching(grantee, team.team_id).await? {
        if &share.owner_id == grantee || share.team_id != team.team_id {
            continue;
        }
        let owner_team = match owners.get(share.owner_id.as_ref()) {
            Some(known) => *known,
            None => {
                let looked_up = team_member(store, roles, &share.owner_id).await?;
                owners.insert(share.owner_id.to_string(), looked_up);
                looked_up
            }
        };
        if !owner_team.is_some_and(|owner_team| reaches(&owner_team, share.team_id)) {
            continue;
        }
        let Some(server) = load(store, &share.owner_id, &share.server_url).await? else {
            continue;
        };
        if !server.enabled {
            continue;
        }
        match usable.iter_mut().find(|seen| {
            seen.server.user_id == share.owner_id && seen.server.url == share.server_url
        }) {
            Some(seen) if share.mode > seen.mode => {
                seen.mode = share.mode;
                seen.share_id = share.id;
            }
            Some(_) => {}
            None => usable.push(SharedServer {
                share_id: share.id,
                server,
                mode: share.mode,
                hidden: false,
            }),
        }
    }
    Ok(usable)
}

/// The servers shared with `grantee` that they may use now, each marked
/// with whether they hid it. Hosts load only the ones not hidden.
#[tracing::instrument(skip(store, roles), err, fields(grantee = %grantee))]
pub async fn shared_with<S>(
    store: &S,
    roles: &dyn SupportRoles,
    grantee: &MacroUserIdStr<'static>,
) -> anyhow::Result<Vec<SharedServer>>
where
    S: McpServerStore + ServerShares,
    anyhow::Error: From<S::Err>,
{
    let mut shared = usable_shares(store, roles, grantee).await?;
    if shared.is_empty() {
        return Ok(shared);
    }
    let hidden = store.hidden_by(grantee).await?;
    for server in &mut shared {
        server.hidden = hidden.iter().any(|(owner, url)| {
            owner == server.server.user_id.as_ref() && *url == server.server.url
        });
    }
    Ok(shared)
}

/// Hide the server `key` names from `grantee`'s own tools, or show it
/// again. Only a server shared with them now can be named.
#[tracing::instrument(skip(store, roles), err, fields(grantee = %grantee, %key))]
pub async fn set_hidden<S>(
    store: &S,
    roles: &dyn SupportRoles,
    grantee: &MacroUserIdStr<'static>,
    key: &SharedServerKey,
    hidden: bool,
    now: DateTime<Utc>,
) -> Result<(), ShareError>
where
    S: McpServerStore + ServerShares,
    anyhow::Error: From<S::Err>,
{
    let shared = usable_shares(store, roles, grantee)
        .await
        .map_err(ShareError::Unavailable)?
        .into_iter()
        .find(|shared| shared.key() == *key)
        .ok_or(ShareError::NotFound)?;
    store
        .set_hidden(
            grantee,
            &shared.server.user_id,
            &shared.server.url,
            hidden,
            now,
        )
        .await?;
    Ok(())
}

/// Decide whether `request` may run, checked fresh on every call: a
/// revocation, a team or role change, or the server being removed or turned
/// off takes effect on the next call. A view-only share runs only tools the
/// server marks read-only; a tool it says nothing about counts as a write.
/// A share runs only while a person is driving. Every share is held to
/// [`limits`]; the owner's own use is not. A shared call it allows is
/// already recorded as pending (its [`UseGrant::Shared::use_id`]); the
/// caller finishes it with the outcome.
#[tracing::instrument(
    skip(store, roles, request),
    err,
    fields(principal = %request.principal, owner = %request.owner, tool = request.tool)
)]
pub async fn authorize_server_use<S>(
    store: &S,
    roles: &dyn SupportRoles,
    request: ServerUse<'_>,
) -> Result<UseGrant, UseRefusal>
where
    S: McpServerStore + ServerShares,
    anyhow::Error: From<S::Err>,
{
    if request.principal == request.owner {
        return load(store, request.owner, request.server_url)
            .await
            .map_err(UseRefusal::Unavailable)?
            .filter(|server| server.enabled)
            .map(UseGrant::Own)
            .ok_or(UseRefusal::NotConnected);
    }
    let shared = usable_shares(store, roles, request.principal)
        .await
        .map_err(UseRefusal::Unavailable)?
        .into_iter()
        .find(|shared| {
            &shared.server.user_id == request.owner && shared.server.url == request.server_url
        })
        .ok_or(UseRefusal::NotShared)?;
    if !request.attended {
        return Err(UseRefusal::Unattended);
    }
    if shared.mode == ShareMode::ReadOnly && !request.read_only {
        return Err(UseRefusal::ReadOnly(request.tool.to_owned()));
    }
    // The use is counted and recorded pending in one atomic step, before
    // anything is sent: concurrent calls can never together pass a limit,
    // and a call is on record before it reaches the server.
    let pending = use_record(
        &shared,
        request.principal,
        request.tool,
        request.read_only,
        UseOutcome::Pending,
    );
    let now = pending.used_at;
    let day_start = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map(|start| start.and_utc())
        .unwrap_or(now);
    match store
        .reserve_use(&pending, now - Duration::minutes(1), day_start)
        .await
    {
        Ok(true) => Ok(UseGrant::Shared {
            shared,
            use_id: pending.id,
        }),
        Ok(false) => Err(UseRefusal::Limit),
        Err(error) => {
            tracing::error!(error = ?error, "could not record a shared server call");
            Err(UseRefusal::NotRecorded)
        }
    }
}

/// The gate every host holding shared servers calls on every call.
/// Object-safe (`async_trait`) so hosts hold it as `Arc<dyn ServerShareGate>`
/// without naming the store type.
#[async_trait::async_trait]
pub trait ServerShareGate: Send + Sync {
    /// See [`shared_with`].
    async fn shared_with(
        &self,
        grantee: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Vec<SharedServer>>;

    /// See [`authorize_server_use`].
    async fn authorize(&self, request: ServerUse<'_>) -> Result<UseGrant, UseRefusal>;

    /// Set the outcome of a call [`Self::authorize`] recorded as pending;
    /// a failure is logged (the row stays pending, which still counts
    /// toward the share's limits).
    async fn finish(&self, id: Uuid, outcome: UseOutcome);

    /// Record one use through a share, best effort: a refusal. A failure
    /// is logged, never the caller's error.
    async fn record(&self, record: ServerShareUse);
}

/// [`ServerShareGate`] over the server store.
pub struct ServerSharing<S> {
    store: Arc<S>,
    roles: Arc<dyn SupportRoles>,
}

impl<S> ServerSharing<S> {
    /// Build the gate.
    pub fn new(store: Arc<S>, roles: Arc<dyn SupportRoles>) -> Self {
        Self { store, roles }
    }
}

#[async_trait::async_trait]
impl<S> ServerShareGate for ServerSharing<S>
where
    S: McpServerStore + ServerShares,
    anyhow::Error: From<S::Err>,
{
    async fn shared_with(
        &self,
        grantee: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Vec<SharedServer>> {
        shared_with(self.store.as_ref(), self.roles.as_ref(), grantee).await
    }

    async fn authorize(&self, request: ServerUse<'_>) -> Result<UseGrant, UseRefusal> {
        authorize_server_use(self.store.as_ref(), self.roles.as_ref(), request).await
    }

    async fn finish(&self, id: Uuid, outcome: UseOutcome) {
        let _ = self.store.finish_use(id, outcome).await.inspect_err(
            |error| tracing::error!(error = ?error, "could not finish a shared server use"),
        );
    }

    async fn record(&self, record: ServerShareUse) {
        let _ = self.store.record_use(&record).await.inspect_err(
            |error| tracing::error!(error = ?error, "could not record a shared server use"),
        );
    }
}

/// The connections listing's view of custom server shares: what the user
/// shares, and what is shared with them (never a URL of someone else's).
#[async_trait::async_trait]
impl<S> pipedream_mcp::domain::ports::CustomServerShares for ServerSharing<S>
where
    S: McpServerStore + ServerShares,
    anyhow::Error: From<S::Err>,
{
    async fn listed(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<pipedream_mcp::domain::models::ListedServerShares> {
        use pipedream_mcp::domain::models::{ListedOwnServerShare, ListedSharedServer};
        let own = self.store.list(user).await?;
        let shared_by_you = server_shares(self.store.as_ref(), self.roles.as_ref(), user, None)
            .await?
            .into_iter()
            .map(|share| ListedOwnServerShare {
                server_name: own
                    .iter()
                    .find(|server| server.url == share.server_url)
                    .map(|server| server.server_name.clone())
                    .unwrap_or_default(),
                shared_with: match share.grantee {
                    ShareGrantee::Team => "team".to_owned(),
                    ShareGrantee::Member(member) => member.to_string(),
                },
                mode: share.mode,
            })
            .collect();
        let shared_with_you = shared_with(self.store.as_ref(), self.roles.as_ref(), user)
            .await?
            .into_iter()
            .map(|shared| ListedSharedServer {
                key: shared.key().to_string(),
                server_name: shared.server.server_name.clone(),
                shared_by: shared.server.user_id.to_string(),
                mode: shared.mode,
                hidden: shared.hidden,
            })
            .collect();
        Ok(pipedream_mcp::domain::models::ListedServerShares {
            shared_by_you,
            shared_with_you,
        })
    }
}

/// A use record for `outcome` of `tool` through `shared`, by `grantee`, now.
pub fn use_record(
    shared: &SharedServer,
    grantee: &MacroUserIdStr<'static>,
    tool: &str,
    read_only: bool,
    outcome: UseOutcome,
) -> ServerShareUse {
    ServerShareUse {
        id: Uuid::now_v7(),
        share_id: Some(shared.share_id),
        owner_id: shared.server.user_id.clone(),
        server_url: shared.server.url.clone(),
        grantee_id: grantee.clone(),
        // The column holds 1 to 200 characters; a server's tool name is
        // its own, so it is cut to fit rather than trusted.
        tool: recorded_tool(tool),
        read_only,
        outcome,
        used_at: Utc::now(),
    }
}

/// `tool` as the use log keeps it: at most 200 characters, never empty.
fn recorded_tool(tool: &str) -> String {
    const MAX_TOOL_CHARS: usize = 200;
    let cut: String = tool.chars().take(MAX_TOOL_CHARS).collect();
    if cut.is_empty() {
        "tool".to_owned()
    } else {
        cut
    }
}

/// Delete use records older than [`USE_RETENTION_DAYS`]; returns how many.
#[tracing::instrument(skip(store), err)]
pub async fn prune_share_uses<S: ServerShares>(
    store: &S,
    now: DateTime<Utc>,
) -> anyhow::Result<u64> {
    store
        .delete_uses_before(now - Duration::days(USE_RETENTION_DAYS))
        .await
}
