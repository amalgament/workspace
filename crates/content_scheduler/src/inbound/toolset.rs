//! Content scheduler tools for the internal AI and MCP clients: the same
//! use cases as the Content app's screens. No tool sends a post: a
//! scheduled post waits for its owner's approval card, which only their own
//! click decides, and then goes out at its time.

#[cfg(test)]
mod test;

use std::sync::Arc;

use ai_toolset::{
    AsyncTool, AsyncToolCollection, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations,
    ToolCallError, ToolResult,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::view::{AccountView, PostView};
use crate::domain::gate::{self, ContentGate};
use crate::domain::models::{
    ContentError, NewPost, PostChange, PostContent, PostFilter, PostId, PostStatus, Target,
};
use crate::domain::service::ContentScheduler;

/// What the tools call.
#[derive(Clone)]
pub struct ContentToolContext {
    /// The content scheduler.
    pub service: Arc<dyn ContentScheduler>,
}

/// The content scheduler tools.
#[must_use]
pub fn content_toolset() -> AsyncToolCollection<ContentToolContext> {
    AsyncToolCollection::new()
        .add_tool::<ListSocialAccounts, ContentToolContext>()
        .add_tool::<ListScheduledPosts, ContentToolContext>()
        .add_tool::<CreateScheduledPost, ContentToolContext>()
        .add_tool::<EditScheduledPost, ContentToolContext>()
        .add_tool::<CancelScheduledPost, ContentToolContext>()
        .add_tool::<RetryScheduledPost, ContentToolContext>()
}

/// Hides the content tools from people whose flag is off
/// ([`crate::domain::gate`]), for `ai_toolset::hidden::install`. It reads
/// only what the gate already knows ([`ContentGate::listed`]), so a tool
/// list never waits on the flag service.
pub struct HiddenWhenOff(pub Arc<dyn ContentGate>);

impl ai_toolset::hidden::HiddenTools for HiddenWhenOff {
    fn hidden<'a>(
        &'a self,
        user: &'a macro_user_id::user_id::MacroUserIdStr<'static>,
    ) -> ai_toolset::outside::MeterFuture<'a, Vec<&'static str>> {
        let hidden = if self.0.listed(user) {
            Vec::new()
        } else {
            gate::TOOLS.to_vec()
        };
        Box::pin(std::future::ready(hidden))
    }
}

fn tool_error(error: ContentError) -> ToolCallError {
    let description = match &error {
        ContentError::NotFound => "No such post of yours.".to_owned(),
        ContentError::Disabled => "Scheduled posts are not available to this person.".to_owned(),
        ContentError::Internal(_) => "The content scheduler failed; try again shortly.".to_owned(),
        other => other.to_string(),
    };
    ToolCallError {
        internal_error: anyhow::anyhow!("{error}"),
        description,
    }
}

/// Posts in a listing.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PostList {
    /// The posts, by time.
    pub posts: Vec<PostView>,
}

/// Platforms and whether they are connected.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountList {
    /// Each platform.
    pub accounts: Vec<AccountView>,
}

/// List the social platforms posts can go to and which are connected.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ListSocialAccounts",
    description = "List the social platforms a scheduled post can go to (Facebook Page, Instagram, LinkedIn, X, Threads, TikTok, Pinterest, Google Business Profile, Reddit), whether the user connected each, and each platform's rules: what destination it needs, its character limit, whether it needs a title, and what media it takes. To connect one, use StartConnection with the platform's app."
)]
pub struct ListSocialAccounts {}

/// List the user's scheduled posts.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ListScheduledPosts",
    description = "List the user's social posts in the Content scheduler: drafts, scheduled, posted, failed and canceled, with each account's outcome. Filter by a time range (ISO 8601) or status. A scheduled post with waitingForApproval true will not go out until the user approves its card at approvalUrl."
)]
pub struct ListScheduledPosts {
    /// Only posts at or after this time.
    #[serde(default)]
    pub from: Option<DateTime<Utc>>,
    /// Only posts before this time.
    #[serde(default)]
    pub to: Option<DateTime<Utc>>,
    /// Only posts in this state.
    #[serde(default)]
    pub status: Option<PostStatus>,
}

/// Create a social post, as a draft or scheduled.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "CreateScheduledPost",
    description = "Create a social post in the Content scheduler for the user's connected accounts. Set schedule true with scheduledAt to schedule it; it then waits for the user's approval card and goes out at its time only once they approve it (nothing is sent by this tool). Leave schedule false for a draft. Check ListSocialAccounts first for connected platforms, destinations and limits; problems come back as fixes to make."
)]
pub struct CreateScheduledPost {
    /// What it says: text, optional title (Reddit and Pinterest need one),
    /// link, media document ids and per-platform text.
    #[serde(flatten)]
    pub content: PostContent,
    /// Where it goes: each platform, with a destination where the platform
    /// needs one (see ListSocialAccounts).
    pub targets: Vec<Target>,
    /// When it goes out, ISO 8601 with an offset.
    #[serde(default)]
    pub scheduled_at: Option<DateTime<Utc>>,
    /// The user's IANA time zone, such as America/Denver.
    pub time_zone: String,
    /// True to schedule it (waiting for the user's approval); false keeps a draft.
    #[serde(default)]
    pub schedule: bool,
}

/// Change a post that has not gone out.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "EditScheduledPost",
    description = "Change a draft, scheduled or failed post: its content, targets, time or zone, or schedule a draft (schedule true) or unschedule it (schedule false). Fields left out stay. Any change to a scheduled post needs the user's approval again."
)]
pub struct EditScheduledPost {
    /// The post.
    pub id: PostId,
    /// The change.
    #[serde(flatten)]
    pub change: PostChange,
}

/// Cancel a post that has not gone out.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "CancelScheduledPost",
    description = "Cancel a draft, scheduled or failed post so it never goes out. A post that already went out cannot be canceled here."
)]
pub struct CancelScheduledPost {
    /// The post.
    pub id: PostId,
}

/// Send a failed post again.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "RetryScheduledPost",
    description = "Schedule a failed post's accounts that did not get it again, now or at its time if later; accounts it already reached are not posted again. It waits for the user's approval again. An account with status unknown may already have the post: ask the user to check that platform, and set checkedPlatform true only after the user says it is not there."
)]
pub struct RetryScheduledPost {
    /// The post.
    pub id: PostId,
    /// True only when the user checked each account with status unknown and
    /// the post is not there; without it such a post is refused.
    #[serde(default)]
    pub checked_platform: bool,
}

impl ToolAnnotated for ListSocialAccounts {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::read_only("List social accounts").with_idempotent();
}
impl ToolAnnotated for ListScheduledPosts {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::read_only("List scheduled posts").with_idempotent();
}
impl ToolAnnotated for CreateScheduledPost {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::additive("Create scheduled post");
}
impl ToolAnnotated for EditScheduledPost {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::additive("Edit scheduled post");
}
impl ToolAnnotated for CancelScheduledPost {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::destructive("Cancel scheduled post").with_idempotent();
}
impl ToolAnnotated for RetryScheduledPost {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::additive("Retry scheduled post");
}

#[async_trait]
impl AsyncTool<ContentToolContext> for ListSocialAccounts {
    type Output = AccountList;
    async fn call(
        &self,
        context: ServiceContext<ContentToolContext>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let accounts = context
            .service
            .accounts(&request.user_id)
            .await
            .map_err(tool_error)?;
        Ok(AccountList {
            accounts: accounts.into_iter().map(Into::into).collect(),
        })
    }
}

#[async_trait]
impl AsyncTool<ContentToolContext> for ListScheduledPosts {
    type Output = PostList;
    async fn call(
        &self,
        context: ServiceContext<ContentToolContext>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let filter = PostFilter {
            from: self.from,
            to: self.to,
            status: self.status,
        };
        let posts = context
            .service
            .list(&request.user_id, &filter)
            .await
            .map_err(tool_error)?;
        Ok(PostList {
            posts: posts.into_iter().map(Into::into).collect(),
        })
    }
}

#[async_trait]
impl AsyncTool<ContentToolContext> for CreateScheduledPost {
    type Output = PostView;
    async fn call(
        &self,
        context: ServiceContext<ContentToolContext>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let post = NewPost {
            content: self.content.clone(),
            targets: self.targets.clone(),
            scheduled_at: self.scheduled_at,
            time_zone: self.time_zone.clone(),
            schedule: self.schedule,
        };
        context
            .service
            .create(&request.user_id, post)
            .await
            .map(Into::into)
            .map_err(tool_error)
    }
}

#[async_trait]
impl AsyncTool<ContentToolContext> for EditScheduledPost {
    type Output = PostView;
    async fn call(
        &self,
        context: ServiceContext<ContentToolContext>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        context
            .service
            .edit(&request.user_id, self.id, self.change.clone())
            .await
            .map(Into::into)
            .map_err(tool_error)
    }
}

#[async_trait]
impl AsyncTool<ContentToolContext> for CancelScheduledPost {
    type Output = PostView;
    async fn call(
        &self,
        context: ServiceContext<ContentToolContext>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        context
            .service
            .cancel(&request.user_id, self.id)
            .await
            .map(Into::into)
            .map_err(tool_error)
    }
}

#[async_trait]
impl AsyncTool<ContentToolContext> for RetryScheduledPost {
    type Output = PostView;
    async fn call(
        &self,
        context: ServiceContext<ContentToolContext>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        context
            .service
            .retry(&request.user_id, self.id, self.checked_platform)
            .await
            .map(Into::into)
            .map_err(tool_error)
    }
}
