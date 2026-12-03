//! A post as the web app, the SDK and the AI tools see it: one shape for
//! every reader.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::domain::models::{
    ApprovalState, Delivery, DeliveryError, DeliveryStatus, MediaRef, PostId, PostStatus,
    ScheduledPost, SocialAccount,
};
use crate::domain::platforms::{LinkUse, MediaNeed, Platform};

/// The web app's approval page, under which each card has its id.
pub const APPROVAL_PATH: &str = "/app/approvals";

/// A post.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PostView {
    /// Its id, for the other post tools.
    pub id: PostId,
    /// Its title, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Its text.
    pub text: String,
    /// Its link, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// Its images and videos (document ids).
    pub media: Vec<MediaRef>,
    /// Text for single platforms in place of `text`.
    pub variants: BTreeMap<Platform, String>,
    /// Where it goes and how each went.
    pub deliveries: Vec<DeliveryView>,
    /// When it goes out (UTC); absent for a draft without a time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_at: Option<DateTime<Utc>>,
    /// That time in the owner's zone, for people.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_time: Option<String>,
    /// The owner's zone.
    pub time_zone: String,
    /// Where it stands.
    pub status: PostStatus,
    /// Where the owner's approval stands.
    pub approval: ApprovalState,
    /// True while it is scheduled and not approved yet: it will not go out
    /// until the owner approves its card.
    pub waiting_for_approval: bool,
    /// The approval card's page, once asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_url: Option<String>,
    /// Why it failed as a whole, when it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// When it last changed.
    pub updated_at: DateTime<Utc>,
}

impl From<ScheduledPost> for PostView {
    fn from(post: ScheduledPost) -> Self {
        let local_time = post.scheduled_at.map(|at| {
            at.with_timezone(&post.time_zone)
                .format("%a %b %-d, %Y %-I:%M %p %Z")
                .to_string()
        });
        let waiting_for_approval =
            post.status == PostStatus::Scheduled && post.approval != ApprovalState::Approved;
        Self {
            id: post.id,
            title: post.content.title,
            text: post.content.text,
            link: post.content.link,
            media: post.content.media,
            variants: post.content.variants,
            deliveries: post.deliveries.into_iter().map(Into::into).collect(),
            scheduled_at: post.scheduled_at,
            local_time,
            time_zone: post.time_zone.name().to_owned(),
            status: post.status,
            approval: post.approval,
            waiting_for_approval,
            approval_url: post.approval_id.map(|id| format!("{APPROVAL_PATH}/{id}")),
            error: post.error,
            updated_at: post.updated_at,
        }
    }
}

/// One account's delivery as readers see it: its outcome and, when it did
/// not go out, only a category and our own message (never a provider's
/// answer). The bound connection id stays inside.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DeliveryView {
    /// The platform.
    pub platform: Platform,
    /// Where on the platform it goes, when the platform needs one.
    pub destination: String,
    /// Where it stands. `unknown` means it may have gone out: check the
    /// platform, then retry with the check confirmed.
    pub status: DeliveryStatus,
    /// The platform's id for the post, once posted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    /// Why it did not go out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<DeliveryError>,
    /// Times it was tried.
    pub attempts: u8,
    /// When it went out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub posted_at: Option<DateTime<Utc>>,
}

impl From<Delivery> for DeliveryView {
    fn from(delivery: Delivery) -> Self {
        Self {
            platform: delivery.platform,
            destination: delivery.destination,
            status: delivery.status,
            external_id: delivery.external_id,
            error: delivery.error,
            attempts: delivery.attempts,
            posted_at: delivery.posted_at,
        }
    }
}

/// A platform, whether the person connected it, and what it takes.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AccountView {
    /// The platform.
    pub platform: Platform,
    /// Its name.
    pub label: &'static str,
    /// The connected app to connect for it (StartConnection's app).
    pub app: &'static str,
    /// Whether the person connected it.
    pub connected: bool,
    /// What `destination` must name, when the platform needs one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination: Option<&'static str>,
    /// Most characters in the text.
    pub text_limit: usize,
    /// Whether it needs a title (and its limit).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_limit: Option<usize>,
    /// What media it takes: `optional`, `required`, `video` or `none`.
    pub media: &'static str,
    /// Most media items.
    pub max_media: usize,
    /// Whether a link counts toward the text limit.
    pub link_in_text: bool,
}

impl From<SocialAccount> for AccountView {
    fn from(account: SocialAccount) -> Self {
        let spec = account.platform.spec();
        Self {
            platform: account.platform,
            label: spec.label,
            app: spec.toolkit,
            connected: account.connected,
            destination: spec.destination,
            text_limit: spec.text_limit,
            title_limit: spec.title,
            media: match spec.media {
                MediaNeed::Optional => "optional",
                MediaNeed::Required => "required",
                MediaNeed::Video => "video",
                MediaNeed::Unsupported => "none",
            },
            max_media: spec.max_media,
            link_in_text: spec.link == LinkUse::InText,
        }
    }
}
