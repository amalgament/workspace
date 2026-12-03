//! Shared connections: the owner of a connection lets their team, or chosen
//! members of it, use it through their AI. See the crate's `SECURITY.md`.

use super::{MacroUserIdStr, PipedreamConnection};
use chrono::{DateTime, Utc};
use uuid::Uuid;

/// What a share lets its grantee do with the connection.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
    utoipa::ToSchema,
    schemars::JsonSchema,
    strum::EnumString,
    strum::IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum ShareMode {
    /// Only actions the provider marks read-only ("Can view").
    ReadOnly,
    /// Any action ("Can make changes").
    ReadWrite,
    /// Only the routines of the grantee (the whole team, or one member's),
    /// and only actions that create a draft in the owner's own mailbox
    /// ([`crate::domain::service::sharing::drafts`]); never a send. Reaches
    /// no one's AI directly: chat, sessions and MCP never see it. "Let team
    /// routines create drafts in your Outlook? They can't send."
    RoutineDrafts,
}

impl ShareMode {
    /// Whether a person's AI uses shares of this mode directly (chat,
    /// sessions, MCP). A routine-drafts share reaches only routine runs.
    pub fn reaches_people(self) -> bool {
        match self {
            Self::ReadOnly | Self::ReadWrite => true,
            Self::RoutineDrafts => false,
        }
    }
}

/// Who a share reaches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShareGrantee {
    /// Everyone on the owner's team.
    Team,
    /// One member of the owner's team.
    Member(MacroUserIdStr<'static>),
}

/// One grant on a connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionShare {
    /// Its id (UUIDv7).
    pub id: Uuid,
    /// The connection's owner, the only person who may share or revoke it.
    pub owner_id: MacroUserIdStr<'static>,
    /// The connection's app.
    pub app_slug: String,
    /// The provider account the owner shared; a reconnect to another
    /// account leaves the grant inert.
    pub account_id: String,
    /// The owner's team when they shared.
    pub team_id: Uuid,
    /// Who it reaches.
    pub grantee: ShareGrantee,
    /// What it allows.
    pub mode: ShareMode,
    /// For a [`ShareMode::RoutineDrafts`] share, the one routine it
    /// reaches; `None` reaches every routine of the grantee. Always `None`
    /// for the other modes.
    pub routine_id: Option<Uuid>,
    /// Who made it (always the owner).
    pub granted_by: MacroUserIdStr<'static>,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// When it was revoked or replaced; a revoked grant reaches no one.
    pub revoked_at: Option<DateTime<Utc>>,
}

impl ConnectionShare {
    /// Whether `other` holds the same place as this grant: one live grant
    /// per connection, grantee, kind (for people or for routines) and
    /// routine. Sharing again into a place replaces its grant.
    pub fn same_place(&self, other: &ConnectionShare) -> bool {
        self.owner_id == other.owner_id
            && self.app_slug == other.app_slug
            && self.grantee == other.grantee
            && self.mode.reaches_people() == other.mode.reaches_people()
            && self.routine_id == other.routine_id
    }
}

/// A person's team, as sharing needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TeamMembership {
    /// The person's team (a person belongs to at most one).
    pub team_id: Uuid,
    /// Whether the person is a staff support seat on a client's team: those
    /// use their own accounts, never share into the team, and receive no
    /// shares.
    pub staff_seat: bool,
}

/// A connection someone else shared with a person that they may use now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedConnection {
    /// The grant that reaches them (the most permissive, when several do).
    pub share_id: Uuid,
    /// The owner's connection: calls through it run on the owner's provider
    /// account, never the grantee's.
    pub connection: PipedreamConnection,
    /// What they may do with it.
    pub mode: ShareMode,
}

/// How a use through a share ended.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    utoipa::ToSchema,
    strum::EnumString,
    strum::IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum UseOutcome {
    /// Recorded before a write share's call is sent; replaced by its
    /// outcome. One left pending means the call's end was never recorded.
    Pending,
    /// The action ran and reported success.
    Ok,
    /// The action ran and failed, or could not be reached.
    Error,
    /// The share did not allow it; nothing was sent to the app.
    Refused,
}

/// One use of a connection through a share. Never holds the call's
/// arguments or result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareUse {
    /// Its id (UUIDv7).
    pub id: Uuid,
    /// The grant used; `None` when no live grant matched.
    pub share_id: Option<Uuid>,
    /// The connection's owner.
    pub owner_id: MacroUserIdStr<'static>,
    /// The connection's app.
    pub app_slug: String,
    /// The provider account the call ran on.
    pub account_id: String,
    /// Who used it.
    pub grantee_id: MacroUserIdStr<'static>,
    /// The provider action (tool slug) called.
    pub tool: String,
    /// Whether the provider marks the action read-only.
    pub read_only: bool,
    /// How it ended.
    pub outcome: UseOutcome,
    /// When.
    pub used_at: DateTime<Utc>,
}

/// Counted calls (any outcome but refused), for the share limits: the
/// share's own per-minute count, and the connection's per-minute and daily
/// counts across all its shares (the owner's provider quota is per
/// connection).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShareUseCounts {
    /// Calls through this share in the last minute.
    pub last_minute: u32,
    /// Calls through any share of the connection in the last minute.
    pub connection_last_minute: u32,
    /// Calls through any share of the connection since midnight UTC.
    pub today: u32,
    /// Of those, calls to actions not marked read-only.
    pub writes_today: u32,
}

/// Custom MCP server shares as the connections listing shows them. The
/// rules and rows are `mcp_client`'s; this is only what a person is told.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
pub struct ListedServerShares {
    /// Shares of the person's own custom servers.
    pub shared_by_you: Vec<ListedOwnServerShare>,
    /// Custom servers teammates shared with the person.
    pub shared_with_you: Vec<ListedSharedServer>,
}

/// One share of the person's own custom server. Never its URL: this goes
/// to the model, and some servers carry a key in their URL.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
pub struct ListedOwnServerShare {
    /// The server's display name.
    pub server_name: String,
    /// `team`, or the teammate's user id.
    pub shared_with: String,
    /// What the share allows.
    pub mode: ShareMode,
}

/// One custom server a teammate shared with the person. Never its URL.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
pub struct ListedSharedServer {
    /// What the person names it by.
    pub key: String,
    /// The server's display name.
    pub server_name: String,
    /// The owner's user id: calls run with their sign-in to the server.
    pub shared_by: String,
    /// What the person may do with it.
    pub mode: ShareMode,
    /// Whether the person hid it from their own tools.
    pub hidden: bool,
}
