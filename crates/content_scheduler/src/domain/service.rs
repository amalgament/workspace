//! What people and the AI do with posts: list, create, edit, cancel and
//! retry. Nothing here sends: scheduling a post makes it wait for its
//! owner's approval card, and the [`super::scheduler`] sends approved posts
//! at their time.

#[cfg(test)]
mod test;

use std::collections::BTreeSet;
use std::str::FromStr;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use chrono_tz::Tz;
use macro_user_id::user_id::MacroUserIdStr;
use strum::IntoEnumIterator;

use super::gate::{ContentGate, InstalledGate};
use super::models::{
    ApprovalState, ContentError, Delivery, DeliveryStatus, NewPost, PostChange, PostContent,
    PostFilter, PostId, PostStatus, ScheduledPost, SocialAccount, Target,
};
use super::platforms::{Draft, Platform};
use super::ports::{PostRepo, SocialAccounts};

/// Most posts one listing returns.
pub const LIST_LIMIT: u32 = 500;

/// Most accounts one post goes to.
pub const MAX_TARGETS: usize = 20;

/// How far in the past a scheduled time may be (a time picked "now" that
/// took a moment to save).
pub const PAST_SLACK: Duration = Duration::minutes(2);

/// The content scheduler's use cases, shared by the HTTP routes and the AI
/// tools. Object safe (`#[async_trait]`): routes and tools hold it as
/// `Arc<dyn ContentScheduler>`.
#[async_trait]
pub trait ContentScheduler: Send + Sync + 'static {
    /// Each platform and whether `user` connected it.
    async fn accounts(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> Result<Vec<SocialAccount>, ContentError>;

    /// `user`'s posts matching `filter`.
    async fn list(
        &self,
        user: &MacroUserIdStr<'static>,
        filter: &PostFilter,
    ) -> Result<Vec<ScheduledPost>, ContentError>;

    /// `user`'s post `id`.
    async fn get(
        &self,
        user: &MacroUserIdStr<'static>,
        id: PostId,
    ) -> Result<ScheduledPost, ContentError>;

    /// A new post, a draft or scheduled (waiting for approval).
    async fn create(
        &self,
        user: &MacroUserIdStr<'static>,
        post: NewPost,
    ) -> Result<ScheduledPost, ContentError>;

    /// Change a post that has not gone out. Any change to a scheduled post
    /// needs a new approval.
    async fn edit(
        &self,
        user: &MacroUserIdStr<'static>,
        id: PostId,
        change: PostChange,
    ) -> Result<ScheduledPost, ContentError>;

    /// Cancel a post that has not gone out; it never goes out.
    async fn cancel(
        &self,
        user: &MacroUserIdStr<'static>,
        id: PostId,
    ) -> Result<ScheduledPost, ContentError>;

    /// Send a failed post's deliveries that did not go out again, now,
    /// after a new approval. A delivery that may have gone out (unknown) is
    /// sent again only with `checked`: the person says they checked the
    /// platform and it is not there.
    async fn retry(
        &self,
        user: &MacroUserIdStr<'static>,
        id: PostId,
        checked: bool,
    ) -> Result<ScheduledPost, ContentError>;
}

/// [`ContentScheduler`] over a store and the person's connections.
pub struct ContentService<Repo, Accounts> {
    repo: Repo,
    accounts: Accounts,
    gate: Arc<dyn ContentGate>,
}

impl<Repo: PostRepo, Accounts: SocialAccounts> ContentService<Repo, Accounts> {
    /// Over `repo` and `accounts`, gated by the process's installed gate.
    pub fn new(repo: Repo, accounts: Accounts) -> Self {
        Self {
            repo,
            accounts,
            gate: Arc::new(InstalledGate),
        }
    }

    /// The same, gated by `gate` instead.
    #[must_use]
    pub fn with_gate(mut self, gate: Arc<dyn ContentGate>) -> Self {
        self.gate = gate;
        self
    }

    /// Refuse unless the scheduler is on for `user`.
    async fn on(&self, user: &MacroUserIdStr<'static>) -> Result<(), ContentError> {
        if self.gate.enabled(user).await {
            Ok(())
        } else {
            Err(ContentError::Disabled)
        }
    }

    async fn owned(
        &self,
        user: &MacroUserIdStr<'static>,
        id: PostId,
    ) -> Result<ScheduledPost, ContentError> {
        self.repo
            .get(user, id)
            .await
            .map_err(ContentError::internal)?
            .ok_or(ContentError::NotFound)
    }

    /// Store `next` over `read`, or say someone else changed it first.
    async fn save(
        &self,
        read: &ScheduledPost,
        mut next: ScheduledPost,
    ) -> Result<ScheduledPost, ContentError> {
        next.revision = read.revision + 1;
        next.updated_at = Utc::now();
        let saved = self
            .repo
            .update(&next, read.revision)
            .await
            .map_err(ContentError::internal)?;
        if !saved {
            return Err(ContentError::Invalid(
                "This post changed while you edited it; open it again and retry.".to_owned(),
            ));
        }
        Ok(next)
    }

    /// Everything that keeps `post` from being scheduled, as one message.
    async fn check_schedulable(
        &self,
        user: &MacroUserIdStr<'static>,
        post: &ScheduledPost,
    ) -> Result<(), ContentError> {
        let mut problems = Vec::new();

        match post.scheduled_at {
            None => problems.push("Pick a time to post it.".to_owned()),
            Some(at) if at < Utc::now() - PAST_SLACK => {
                problems.push("That time has passed; pick a later one.".to_owned());
            }
            Some(_) => {}
        }
        if post.deliveries.is_empty() {
            problems.push("Pick at least one account to post to.".to_owned());
        }

        let connected = self
            .accounts
            .connected(user)
            .await
            .map_err(ContentError::internal)?;
        for delivery in &post.deliveries {
            let spec = delivery.platform.spec();
            if !connected.iter().any(|toolkit| toolkit == spec.toolkit) {
                problems.push(format!("Connect {} first.", spec.label));
            }
            problems.extend(spec.problems(Draft {
                text: post.content.text_for(delivery.platform),
                title: post.content.title.as_deref(),
                link: post.content.link.as_deref(),
                destination: &delivery.destination,
                media: post.content.media.len(),
            }));
        }

        if problems.is_empty() {
            Ok(())
        } else {
            problems.dedup();
            Err(ContentError::Invalid(problems.join(" ")))
        }
    }
}

fn zone(name: &str) -> Result<Tz, ContentError> {
    Tz::from_str(name).map_err(|_| {
        ContentError::Invalid(format!(
            "{name} is not a time zone; use an IANA name such as America/Denver."
        ))
    })
}

/// Media as given, with no version: the version is bound when the owner
/// is asked to approve it, never taken from the caller.
fn unpinned(mut content: PostContent) -> PostContent {
    for file in &mut content.media {
        file.version_id = None;
    }
    content
}

/// The labels of the accounts that may already have `post`.
fn unknown_labels(post: &ScheduledPost) -> String {
    let labels: Vec<&str> = post
        .deliveries
        .iter()
        .filter(|delivery| delivery.status == DeliveryStatus::Unknown)
        .map(|delivery| delivery.platform.spec().label)
        .collect();
    labels.join(", ")
}

/// Deliveries that did not go out set to go again, unbound (they are bound
/// again when asked). `unknown` too when the person checked the platform.
fn reopen(post: &mut ScheduledPost, unknown: bool) {
    for delivery in &mut post.deliveries {
        let again = match delivery.status {
            DeliveryStatus::Failed | DeliveryStatus::NeedsApproval => true,
            DeliveryStatus::Unknown => unknown,
            _ => false,
        };
        if again {
            delivery.status = DeliveryStatus::Pending;
            delivery.error = None;
        }
        if delivery.status == DeliveryStatus::Pending {
            delivery.connection_id = None;
        }
    }
}

/// One delivery per distinct target, refusing too many.
fn deliveries(targets: Vec<Target>) -> Result<Vec<Delivery>, ContentError> {
    let distinct: BTreeSet<Target> = targets
        .into_iter()
        .map(|target| Target {
            platform: target.platform,
            destination: target.destination.trim().to_owned(),
        })
        .collect();
    if distinct.len() > MAX_TARGETS {
        return Err(ContentError::Invalid(format!(
            "A post goes to at most {MAX_TARGETS} accounts."
        )));
    }
    Ok(distinct.into_iter().map(Delivery::pending).collect())
}

fn status_for(schedule: bool) -> PostStatus {
    if schedule {
        PostStatus::Scheduled
    } else {
        PostStatus::Draft
    }
}

#[async_trait]
impl<Repo: PostRepo, Accounts: SocialAccounts> ContentScheduler for ContentService<Repo, Accounts> {
    #[tracing::instrument(name = "content.accounts", skip_all, err)]
    async fn accounts(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> Result<Vec<SocialAccount>, ContentError> {
        self.on(user).await?;
        let connected = self
            .accounts
            .connected(user)
            .await
            .map_err(ContentError::internal)?;
        Ok(Platform::iter()
            .map(|platform| SocialAccount {
                platform,
                connected: connected
                    .iter()
                    .any(|toolkit| toolkit == platform.spec().toolkit),
            })
            .collect())
    }

    #[tracing::instrument(name = "content.list", skip_all, err)]
    async fn list(
        &self,
        user: &MacroUserIdStr<'static>,
        filter: &PostFilter,
    ) -> Result<Vec<ScheduledPost>, ContentError> {
        self.on(user).await?;
        self.repo
            .list(user, filter, LIST_LIMIT)
            .await
            .map_err(ContentError::internal)
    }

    #[tracing::instrument(name = "content.get", skip_all, fields(post_id = %id), err)]
    async fn get(
        &self,
        user: &MacroUserIdStr<'static>,
        id: PostId,
    ) -> Result<ScheduledPost, ContentError> {
        self.on(user).await?;
        self.owned(user, id).await
    }

    #[tracing::instrument(name = "content.create", skip_all, fields(post_id, schedule = post.schedule), err)]
    async fn create(
        &self,
        user: &MacroUserIdStr<'static>,
        post: NewPost,
    ) -> Result<ScheduledPost, ContentError> {
        self.on(user).await?;
        let now = Utc::now();
        let created = ScheduledPost {
            id: PostId::generate(),
            user_id: user.clone(),
            content: unpinned(post.content),
            deliveries: deliveries(post.targets)?,
            scheduled_at: post.scheduled_at,
            time_zone: zone(&post.time_zone)?,
            status: status_for(post.schedule),
            approval: ApprovalState::NotAsked,
            approval_id: None,
            error: None,
            revision: 0,
            created_at: now,
            updated_at: now,
        };
        tracing::Span::current().record("post_id", tracing::field::display(created.id));
        if post.schedule {
            self.check_schedulable(user, &created).await?;
        }
        self.repo
            .insert(&created)
            .await
            .map_err(ContentError::internal)?;
        Ok(created)
    }

    #[tracing::instrument(name = "content.edit", skip_all, fields(post_id = %id), err)]
    async fn edit(
        &self,
        user: &MacroUserIdStr<'static>,
        id: PostId,
        change: PostChange,
    ) -> Result<ScheduledPost, ContentError> {
        self.on(user).await?;
        let read = self.owned(user, id).await?;
        if !read.status.open() {
            return Err(ContentError::Closed(read.status));
        }
        if read.has_unknown() {
            return Err(ContentError::Invalid(format!(
                "{} may already have this post. Check the platform first, then retry it confirming you checked, or cancel it.",
                unknown_labels(&read)
            )));
        }

        let mut next = read.clone();
        if let Some(content) = change.content {
            next.content = unpinned(content);
        }
        if let Some(targets) = change.targets {
            // An account that already has the post keeps it; it is never
            // posted to again.
            next.deliveries = deliveries(targets)?
                .into_iter()
                .map(|fresh| {
                    read.deliveries
                        .iter()
                        .find(|old| {
                            old.status == DeliveryStatus::Posted && old.target() == fresh.target()
                        })
                        .cloned()
                        .unwrap_or(fresh)
                })
                .collect();
        }
        if let Some(at) = change.scheduled_at {
            next.scheduled_at = Some(at);
        }
        if let Some(name) = change.time_zone {
            next.time_zone = zone(&name)?;
        }
        let schedule = change.schedule.unwrap_or(read.status != PostStatus::Draft);
        next.status = status_for(schedule);
        next.error = None;

        // Whatever changed, the old approval covered the old post: ask again.
        next.approval = ApprovalState::NotAsked;
        next.approval_id = None;
        reopen(&mut next, false);

        if schedule {
            self.check_schedulable(user, &next).await?;
        }
        self.save(&read, next).await
    }

    #[tracing::instrument(name = "content.cancel", skip_all, fields(post_id = %id), err)]
    async fn cancel(
        &self,
        user: &MacroUserIdStr<'static>,
        id: PostId,
    ) -> Result<ScheduledPost, ContentError> {
        self.on(user).await?;
        let read = self.owned(user, id).await?;
        if !read.status.open() {
            return Err(ContentError::Closed(read.status));
        }
        let mut next = read.clone();
        next.status = PostStatus::Canceled;
        self.save(&read, next).await
    }

    #[tracing::instrument(name = "content.retry", skip_all, fields(post_id = %id, checked = checked), err)]
    async fn retry(
        &self,
        user: &MacroUserIdStr<'static>,
        id: PostId,
        checked: bool,
    ) -> Result<ScheduledPost, ContentError> {
        self.on(user).await?;
        let read = self.owned(user, id).await?;
        if read.status != PostStatus::Failed {
            return Err(ContentError::Invalid(
                "Only a failed post can be retried.".to_owned(),
            ));
        }
        if read.has_unknown() && !checked {
            return Err(ContentError::Invalid(format!(
                "{} may already have this post: the platform did not answer in time. Check there first; if it is not there, retry and confirm you checked.",
                unknown_labels(&read)
            )));
        }
        let now: DateTime<Utc> = Utc::now();
        let mut next = read.clone();
        // Posted deliveries stay posted; the scheduler sends only pending ones.
        reopen(&mut next, checked);
        next.scheduled_at = Some(next.scheduled_at.map_or(now, |at| at.max(now)));
        next.status = PostStatus::Scheduled;
        next.approval = ApprovalState::NotAsked;
        next.approval_id = None;
        next.error = None;
        self.check_schedulable(user, &next).await?;
        self.save(&read, next).await
    }
}
