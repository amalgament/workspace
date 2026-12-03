//! Scheduled posts, their deliveries to accounts, and the errors the
//! service answers with.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use macro_user_id::user_id::MacroUserIdStr;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::platforms::Platform;

/// A scheduled post's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct PostId(pub Uuid);

impl PostId {
    /// A new id (UUIDv7, so ids sort by creation).
    #[must_use]
    pub fn generate() -> Self {
        Self(Uuid::now_v7())
    }
}

impl std::fmt::Display for PostId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// Where a post stands.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::Display, strum::EnumString,
)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum PostStatus {
    /// Being written; it has no time or is not meant to go out yet.
    Draft,
    /// Set to go out at its time, once its owner approved it.
    Scheduled,
    /// Going out now.
    Posting,
    /// Every delivery went out.
    Posted,
    /// At least one delivery failed; the others may have gone out.
    Failed,
    /// Canceled before it went out: it never goes out.
    Canceled,
}

impl PostStatus {
    /// Whether the post can still be edited, scheduled or canceled.
    #[must_use]
    pub fn open(self) -> bool {
        matches!(self, Self::Draft | Self::Scheduled | Self::Failed)
    }
}

/// Where the owner's approval of a scheduled post stands. Every post goes
/// out of the workspace, so none goes out without it.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::Display, strum::EnumString,
)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum ApprovalState {
    /// Not asked yet (a draft, or a post just scheduled or changed).
    NotAsked,
    /// A card waits for the owner.
    Waiting,
    /// The owner approved this exact post; it goes out at its time, once.
    Approved,
    /// The owner declined it; it does not go out.
    Declined,
}

/// Where one delivery stands.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::Display, strum::EnumString,
)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum DeliveryStatus {
    /// Not sent yet.
    Pending,
    /// Being sent now: kept before the call, so a sender that stops leaves
    /// a record that it may have gone out.
    Sending,
    /// The platform took it.
    Posted,
    /// The platform or the connection refused it; nothing went out, so the
    /// person may retry it.
    Failed,
    /// It may have gone out: the call timed out or the sender stopped after
    /// sending. Never sent again on its own; the person checks the platform
    /// and confirms before a retry.
    Unknown,
    /// The account or a media file changed since the owner approved it, so
    /// it did not go out; it needs a new approval.
    NeedsApproval,
}

/// What kind of problem a delivery hit. Only these and our own short
/// message are kept and shown, never a provider's answer, which can echo
/// the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::Display)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum ErrorCategory {
    /// The account is not connected or is off.
    NotConnected,
    /// The connected account is not the one approved.
    AccountChanged,
    /// A media file changed since approval.
    MediaChanged,
    /// A media file is gone, not the owner's, or not an image or video.
    MediaUnavailable,
    /// The post does not fit the platform.
    Invalid,
    /// The platform refused it.
    Refused,
    /// Outside actions are limited or paused for the owner.
    Limited,
    /// It may have gone out; check the platform.
    OutcomeUnknown,
    /// Sending stopped before this account was tried; nothing went out.
    NotSent,
}

/// Why a delivery did not go out: a category and our own short message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DeliveryError {
    /// The kind of problem.
    pub category: ErrorCategory,
    /// What to do, in our words.
    pub message: String,
}

impl DeliveryError {
    /// A problem of `category`, told as `message`.
    #[must_use]
    pub fn new(category: ErrorCategory, message: impl Into<String>) -> Self {
        Self {
            category,
            message: message.into(),
        }
    }
}

/// The post going to one account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
    /// The platform.
    pub platform: Platform,
    /// Where on the platform it goes, when the platform needs it: a Facebook
    /// Page id, a LinkedIn author URN, a Pinterest board id, a Business
    /// Profile location name or a subreddit. Empty for platforms that post
    /// as the connected account itself.
    #[serde(default)]
    pub destination: String,
    /// The connected account the owner approved it for (the Composio
    /// connected account id), bound when the approval is asked. It goes out
    /// only through that account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
    /// Where it stands.
    pub status: DeliveryStatus,
    /// The platform's id for the post, once posted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    /// Why it did not go out, when it did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<DeliveryError>,
    /// Times it was tried.
    #[serde(default)]
    pub attempts: u8,
    /// When it went out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posted_at: Option<DateTime<Utc>>,
}

impl Delivery {
    /// A delivery not sent yet.
    #[must_use]
    pub fn pending(target: Target) -> Self {
        Self {
            platform: target.platform,
            destination: target.destination,
            connection_id: None,
            status: DeliveryStatus::Pending,
            external_id: None,
            error: None,
            attempts: 0,
            posted_at: None,
        }
    }

    /// Where it goes.
    #[must_use]
    pub fn target(&self) -> Target {
        Target {
            platform: self.platform,
            destination: self.destination.clone(),
        }
    }
}

/// An account (and place on it) a post goes to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Target {
    /// The platform; the owner's connected account for it posts.
    pub platform: Platform,
    /// Where on the platform, when it needs one (see [`Delivery::destination`]).
    #[serde(default)]
    pub destination: String,
}

/// A workspace file attached to a post: an image or a video document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct MediaRef {
    /// The document's id.
    pub document_id: String,
    /// The document version the owner approved, bound when the approval is
    /// asked (anything given here is replaced then). Exactly this version
    /// goes out; a newer one needs a new approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<i64>,
}

/// What a post says, shared by every delivery unless a platform has its own
/// text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PostContent {
    /// A title, for platforms that need one (Reddit, Pinterest) and for the
    /// calendar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The text.
    #[serde(default)]
    pub text: String,
    /// A link to share with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// Images or videos, in order.
    #[serde(default)]
    pub media: Vec<MediaRef>,
    /// Text for one platform in place of `text` (a shorter X post).
    #[serde(default)]
    pub variants: BTreeMap<Platform, String>,
}

impl PostContent {
    /// The text that goes to `platform`.
    #[must_use]
    pub fn text_for(&self, platform: Platform) -> &str {
        self.variants
            .get(&platform)
            .map_or(self.text.as_str(), String::as_str)
    }
}

/// One scheduled (or draft) post.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledPost {
    /// Its id.
    pub id: PostId,
    /// Whose post it is: it goes out through their connected accounts, and
    /// only they approve it.
    pub user_id: MacroUserIdStr<'static>,
    /// What it says.
    pub content: PostContent,
    /// Where it goes, one delivery per account.
    pub deliveries: Vec<Delivery>,
    /// When it goes out; `None` for a draft without a time.
    pub scheduled_at: Option<DateTime<Utc>>,
    /// The zone the owner picked the time in, for showing it back.
    pub time_zone: Tz,
    /// Where it stands.
    pub status: PostStatus,
    /// Where the owner's approval stands.
    pub approval: ApprovalState,
    /// The approval card, once asked.
    pub approval_id: Option<Uuid>,
    /// Why it failed as a whole (not approved in time, stopped while
    /// posting), when it did.
    pub error: Option<String>,
    /// Bumped on every change, so a change and a send never cross.
    pub revision: i32,
    /// When it was created.
    pub created_at: DateTime<Utc>,
    /// When it last changed.
    pub updated_at: DateTime<Utc>,
}

impl ScheduledPost {
    /// What the owner approves: everything that decides what goes out where
    /// and when, including the connected account each delivery goes through
    /// and each media file's version. A change to any of it needs a new
    /// approval.
    #[must_use]
    pub fn approval_terms(&self) -> serde_json::Value {
        let targets: Vec<serde_json::Value> = self
            .deliveries
            .iter()
            .map(|delivery| {
                serde_json::json!({
                    "platform": delivery.platform,
                    "destination": delivery.destination,
                    "connectionId": delivery.connection_id,
                })
            })
            .collect();
        serde_json::json!({
            "post": self.id,
            "content": self.content,
            "targets": targets,
            "scheduledAt": self.scheduled_at,
        })
    }

    /// Whether any delivery may have gone out without our knowing.
    #[must_use]
    pub fn has_unknown(&self) -> bool {
        self.deliveries
            .iter()
            .any(|delivery| delivery.status == DeliveryStatus::Unknown)
    }

    /// One sentence for the approval card.
    #[must_use]
    pub fn approval_summary(&self, zone_time: &str) -> String {
        let platforms: Vec<&str> = self
            .deliveries
            .iter()
            .map(|delivery| delivery.platform.spec().label)
            .collect();
        let preview: String = self.content.text.chars().take(80).collect();
        format!(
            "Post \"{preview}\" to {} at {zone_time}",
            platforms.join(", ")
        )
    }
}

/// A new post.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct NewPost {
    /// What it says.
    #[serde(flatten)]
    pub content: PostContent,
    /// Where it goes.
    pub targets: Vec<Target>,
    /// When it goes out; leave out for a draft.
    #[serde(default)]
    pub scheduled_at: Option<DateTime<Utc>>,
    /// The IANA zone the time was picked in, such as `America/Denver`.
    pub time_zone: String,
    /// Schedule it now (it still waits for the owner's approval); false
    /// keeps it a draft.
    #[serde(default)]
    pub schedule: bool,
}

/// A change to a post. Fields left out stay as they are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PostChange {
    /// New content, replacing the old.
    #[serde(default)]
    pub content: Option<PostContent>,
    /// New targets, replacing the old.
    #[serde(default)]
    pub targets: Option<Vec<Target>>,
    /// A new time.
    #[serde(default)]
    pub scheduled_at: Option<DateTime<Utc>>,
    /// A new zone.
    #[serde(default)]
    pub time_zone: Option<String>,
    /// True schedules a draft; false turns a scheduled post back into a
    /// draft.
    #[serde(default)]
    pub schedule: Option<bool>,
}

/// Which posts to list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PostFilter {
    /// Only posts at or after this time (drafts without a time always list).
    #[serde(default)]
    pub from: Option<DateTime<Utc>>,
    /// Only posts before this time.
    #[serde(default)]
    pub to: Option<DateTime<Utc>>,
    /// Only posts in this state.
    #[serde(default)]
    pub status: Option<PostStatus>,
}

/// A social account the owner connected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SocialAccount {
    /// The platform.
    pub platform: Platform,
    /// Whether it is connected and on.
    pub connected: bool,
}

/// Why the content scheduler refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum ContentError {
    /// No such post of this person.
    #[error("no such post")]
    NotFound,
    /// The content scheduler is off for this person (the owner's
    /// `enable-content-scheduler` flag).
    #[error("the content scheduler is not available")]
    Disabled,
    /// The post cannot be changed now (it is going out, went out or was
    /// canceled).
    #[error("this post is {0} and can no longer be changed")]
    Closed(PostStatus),
    /// Something about the post is not allowed; the text says how to fix it.
    #[error("{0}")]
    Invalid(String),
    /// The store or another dependency failed.
    #[error("the content scheduler failed")]
    Internal(rootcause::Report),
}

impl ContentError {
    /// An internal failure from any error.
    pub fn internal<E: std::error::Error + Send + Sync + 'static>(error: E) -> Self {
        Self::Internal(rootcause::Report::new(error).into_dynamic())
    }
}
