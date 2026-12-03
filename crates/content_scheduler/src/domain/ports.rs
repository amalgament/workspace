//! What the content scheduler needs from the outside: where posts are kept,
//! the owner's approval, the connected accounts that post, and the media
//! files.

use std::future::Future;

use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;
use serde_json::Value;
use uuid::Uuid;

use super::models::{DeliveryError, MediaRef, PostFilter, PostId, ScheduledPost};
use super::platforms::MediaFile;

/// Where posts are kept. Every change is conditional on the revision the
/// caller read, so a change and a send never cross.
pub trait PostRepo: Send + Sync + 'static {
    /// The store's own failure.
    type Err: std::error::Error + Send + Sync + 'static;

    /// Keep a new post.
    fn insert(&self, post: &ScheduledPost) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// `user`'s post `id`.
    fn get(
        &self,
        user: &MacroUserIdStr<'static>,
        id: PostId,
    ) -> impl Future<Output = Result<Option<ScheduledPost>, Self::Err>> + Send;

    /// `user`'s posts matching `filter`, by time (drafts without a time
    /// last), at most `limit`.
    fn list(
        &self,
        user: &MacroUserIdStr<'static>,
        filter: &PostFilter,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<ScheduledPost>, Self::Err>> + Send;

    /// Replace the stored post with `post` (whose revision is the next one)
    /// only while the stored revision is `read_revision`; true when it did.
    fn update(
        &self,
        post: &ScheduledPost,
        read_revision: i32,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Scheduled posts whose owner was not asked to approve them yet, oldest
    /// change first, at most `limit`.
    fn unasked(
        &self,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<ScheduledPost>, Self::Err>> + Send;

    /// Scheduled posts whose time is at or before `now`, earliest first, at
    /// most `limit`.
    fn due(
        &self,
        now: DateTime<Utc>,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<ScheduledPost>, Self::Err>> + Send;

    /// Posts still posting since before `before`: their sender stopped.
    fn stalled(
        &self,
        before: DateTime<Utc>,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<ScheduledPost>, Self::Err>> + Send;
}

/// One post the owner must approve.
#[derive(Debug, Clone)]
pub struct ApprovalAsk<'post> {
    /// The owner: only they decide it, and it posts as them.
    pub user: &'post MacroUserIdStr<'static>,
    /// What they approve ([`ScheduledPost::approval_terms`]); any change
    /// makes a new card.
    pub terms: &'post Value,
    /// One sentence for the card.
    pub summary: String,
    /// When the card stops counting: a little after the post's time.
    pub until: DateTime<Utc>,
}

/// The owner's answer so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalAnswer {
    /// Approved, and this answer used it up: send once, now or at the time.
    Approved,
    /// A card waits for the owner.
    Waiting {
        /// The card's id (its page is `/app/approvals/{id}`).
        id: Uuid,
    },
    /// The owner declined it.
    Declined {
        /// The card's id.
        id: Uuid,
    },
}

/// The owner's approval of outward posts: a card in their inbox, decided
/// only by their own click.
pub trait PostApprovals: Send + Sync + 'static {
    /// The approval store's failure.
    type Err: std::error::Error + Send + Sync + 'static;

    /// Ask for `ask`, or answer for the same terms asked before. An approved
    /// answer is used up by this call, so of two callers only one sends.
    fn ask(
        &self,
        ask: ApprovalAsk<'_>,
    ) -> impl Future<Output = Result<ApprovalAnswer, Self::Err>> + Send;
}

/// One call to a connected app's action.
#[derive(Debug, Clone)]
pub struct AppCall<'call> {
    /// Whose connected account runs it.
    pub user: &'call MacroUserIdStr<'static>,
    /// The Composio toolkit.
    pub toolkit: &'static str,
    /// The connected account the owner approved; the call runs only while
    /// the owner's connection for `toolkit` is still exactly this one.
    pub connection_id: &'call str,
    /// The action slug.
    pub action: &'static str,
    /// Its arguments.
    pub arguments: &'call Value,
    /// Whether this call is the one the outside-action meter counts (the
    /// last call of a publish; a container step before it is free).
    pub metered: bool,
}

/// What an action answered.
#[derive(Debug, Clone, PartialEq)]
pub enum ActionAnswer {
    /// It ran; its data.
    Done(Value),
    /// It did not run, or the platform refused it: nothing went out. Only
    /// a category and our own message, never the provider's answer.
    Refused(DeliveryError),
    /// The owner's connection for the toolkit is gone, off, or another
    /// account than the approved one; nothing was called.
    AccountChanged,
    /// The call was made but its answer never came (a timeout, a dropped
    /// connection): it may have gone out.
    Unknown,
}

/// The owner's connected social accounts.
pub trait SocialActions: Send + Sync + 'static {
    /// The connection store's failure, before any call was made (nothing
    /// went out).
    type Err: std::error::Error + Send + Sync + 'static;

    /// The connected account `user` has on for `toolkit` now (its Composio
    /// connected account id), or `None` when there is none.
    fn account(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &'static str,
    ) -> impl Future<Output = Result<Option<String>, Self::Err>> + Send;

    /// Run `call` through the owner's approved connection, metered as an
    /// outside action.
    fn execute(
        &self,
        call: AppCall<'_>,
    ) -> impl Future<Output = Result<ActionAnswer, Self::Err>> + Send;
}

/// Which social toolkits a person connected.
pub trait SocialAccounts: Send + Sync + 'static {
    /// The connection store's failure.
    type Err: std::error::Error + Send + Sync + 'static;

    /// The toolkit slugs `user` connected and has on.
    fn connected(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<Vec<String>, Self::Err>> + Send;
}

/// What the media files of a post resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaAnswer {
    /// Every file, in order, at a URL a platform can fetch for a while:
    /// exactly the approved versions.
    Ready(Vec<MediaFile>),
    /// A file has a newer version than the approved one (or none was
    /// approved): it needs a new approval.
    Changed,
    /// A file is missing, not the owner's to read, or not an image or
    /// video; our own message.
    Refused(String),
}

/// What pinning a post's media to their current versions gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinAnswer {
    /// The same files, each with its current version.
    Pinned(Vec<MediaRef>),
    /// A file is missing, not the owner's to read, or not an image or
    /// video; our own message.
    Refused(String),
}

/// The workspace's files, as the owner may read them.
pub trait MediaLibrary: Send + Sync + 'static {
    /// The document store's failure.
    type Err: std::error::Error + Send + Sync + 'static;

    /// `media` with each file's current version, read as `user`: what the
    /// owner is asked to approve.
    fn pin(
        &self,
        user: &MacroUserIdStr<'static>,
        media: &[MediaRef],
    ) -> impl Future<Output = Result<PinAnswer, Self::Err>> + Send;

    /// Short-lived fetchable URLs for exactly the pinned versions of
    /// `media`, read as `user`; [`MediaAnswer::Changed`] when a file moved
    /// on from its pinned version.
    fn resolve(
        &self,
        user: &MacroUserIdStr<'static>,
        media: &[MediaRef],
    ) -> impl Future<Output = Result<MediaAnswer, Self::Err>> + Send;
}
