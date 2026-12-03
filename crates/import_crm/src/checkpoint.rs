//! Pages of a CRM read kept as they arrive, so a read that stops part way
//! (a rate limit that outlasts the retries, a deploy, a cancel) resumes
//! where it stopped on the next attempt instead of starting over.
//!
//! Pages are kept per user, connected app and provider account. Starting a
//! read claims that key: the claim's [`ReadId`] fences every write, so an
//! older read still running can no longer add pages once a newer one starts,
//! and two reads never mix.

use async_trait::async_trait;
use macro_user_id::user_id::MacroUserIdStr;
use serde_json::Value;

/// One page of one listing, as read.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckpointPage {
    /// Which listing the page belongs to, such as `contacts`.
    pub listing: String,
    /// The position to read from next, or `None` once the listing is done.
    pub next: Option<String>,
    /// The page's records, as the provider returned them.
    pub items: Vec<Value>,
}

/// The read that currently owns a user's pages for one app and account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadId(pub uuid::Uuid);

/// A started read: its id, and the pages an earlier attempt kept.
#[derive(Debug)]
pub struct StartedRead {
    /// Fences this read's writes.
    pub id: ReadId,
    /// Pages kept so far, in the order they were added.
    pub pages: Vec<CheckpointPage>,
}

/// Where readers keep pages. Pages hold provider records, so they are kept
/// only until the read finishes, the app is disconnected, or they expire.
#[async_trait]
pub trait ReadCheckpoints: Send + Sync + 'static {
    /// Start a read of `user`'s `app` account `account`, taking over from any
    /// earlier read of it. Pages past their expiry are dropped first, so a
    /// stale read starts over.
    async fn start(
        &self,
        user: &MacroUserIdStr<'static>,
        app: &str,
        account: &str,
    ) -> anyhow::Result<StartedRead>;

    /// Keep `page` for `read`. `false` when a newer read has taken over, so
    /// the page was not kept.
    async fn add(&self, read: ReadId, page: &CheckpointPage) -> anyhow::Result<bool>;

    /// The read is whole: drop its pages, unless a newer read took over.
    async fn finish(&self, read: ReadId) -> anyhow::Result<()>;

    /// Drop every page and read `user` has for `app`, as when the app is
    /// disconnected.
    async fn forget_app(&self, user: &MacroUserIdStr<'static>, app: &str) -> anyhow::Result<()>;

    /// Drop pages and reads past their expiry, however they were left.
    /// Returns how many pages were dropped.
    async fn sweep_expired(&self) -> anyhow::Result<u64>;
}
