//! Shared custom MCP servers: the person who added a server lets their team,
//! or chosen members of it, use it through their AI. See the crate's
//! `SECURITY.md`. The mode, grantee, outcome and membership types are the
//! connected-app sharing ones (`pipedream_mcp`), so both kinds of share read
//! the same.

use super::{MacroUserIdStr, McpServerRecord};
use chrono::{DateTime, Utc};
pub use pipedream_mcp::domain::models::{
    ShareGrantee, ShareMode, ShareUseCounts, TeamMembership, UseOutcome,
};
use uuid::Uuid;

/// How many hex characters a [`SharedServerKey`] has: a UUID's 128 bits.
const SHARED_KEY_HEX_LEN: usize = 32;

/// What a grantee calls a server shared with them: the id of the grant that
/// reaches them, as 32 hex characters. It is random (UUIDv7) and derived
/// from nothing about the server, so it reveals nothing about the server's
/// URL (some carry a key in it) and cannot be used to test guesses of one.
/// It names nothing until it meets a live share reaching the caller, and
/// sharing again (a new grant) gives the server a new key.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SharedServerKey(String);

impl SharedServerKey {
    /// The key for the grant `share_id`.
    pub fn for_share(share_id: Uuid) -> Self {
        Self(share_id.simple().to_string())
    }

    /// Accept a key from a request: exactly the shape [`Self::for_share`]
    /// produces.
    pub fn parse(segment: &str) -> Option<Self> {
        let valid = segment.len() == SHARED_KEY_HEX_LEN
            && segment
                .chars()
                .all(|character| matches!(character, '0'..='9' | 'a'..='f'));
        valid.then(|| Self(segment.to_owned()))
    }

    /// The key as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for SharedServerKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// One grant on a custom MCP server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerShare {
    /// Its id (UUIDv7).
    pub id: Uuid,
    /// The server's owner, the only person who may share or revoke it.
    pub owner_id: MacroUserIdStr<'static>,
    /// The server's URL, as the owner's row holds it.
    pub server_url: String,
    /// The owner's team when they shared.
    pub team_id: Uuid,
    /// Who it reaches.
    pub grantee: ShareGrantee,
    /// What it allows.
    pub mode: ShareMode,
    /// Who made it (always the owner).
    pub granted_by: MacroUserIdStr<'static>,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// When it was revoked or replaced; a revoked grant reaches no one.
    pub revoked_at: Option<DateTime<Utc>>,
}

/// A server someone else shared with a person that they may use now.
///
/// Holds the owner's row, stored token included: it stays inside the
/// backend (the toolset's connection, the session proxy's stamp) and is
/// never serialized or shown. `Debug` leaves the row out.
#[derive(Clone)]
pub struct SharedServer {
    /// The grant that reaches them (the most permissive, when several do).
    pub share_id: Uuid,
    /// The owner's server: calls through it run with the owner's token.
    pub server: McpServerRecord,
    /// What they may do with it.
    pub mode: ShareMode,
    /// Whether the grantee hid it for themselves.
    pub hidden: bool,
}

impl SharedServer {
    /// What the grantee calls it.
    pub fn key(&self) -> SharedServerKey {
        SharedServerKey::for_share(self.share_id)
    }

    /// The name its tools are listed under for the grantee: marked shared
    /// and ending in a few characters of its key, so it can never be taken
    /// for the grantee's own server of the same name or URL, or for another
    /// teammate's.
    pub fn namespace(&self) -> String {
        // The tail: a UUIDv7 starts with its timestamp, ends with random bits.
        let key = self.key();
        let tail = &key.as_str()[SHARED_KEY_HEX_LEN - 6..];
        format!("shared_{}_{tail}", self.server.server_name)
    }
}

impl std::fmt::Debug for SharedServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedServer")
            .field("share_id", &self.share_id)
            .field("owner", &self.server.user_id)
            .field("server_name", &self.server.server_name)
            .field("mode", &self.mode)
            .field("hidden", &self.hidden)
            .finish()
    }
}

/// One use of a server through a share. Never holds the call's arguments
/// or result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerShareUse {
    /// Its id (UUIDv7).
    pub id: Uuid,
    /// The grant used; `None` when no live grant matched.
    pub share_id: Option<Uuid>,
    /// The server's owner.
    pub owner_id: MacroUserIdStr<'static>,
    /// The server's URL.
    pub server_url: String,
    /// Who used it.
    pub grantee_id: MacroUserIdStr<'static>,
    /// The server's tool called.
    pub tool: String,
    /// Whether the server marks the tool read-only.
    pub read_only: bool,
    /// How it ended.
    pub outcome: UseOutcome,
    /// When.
    pub used_at: DateTime<Utc>,
}
