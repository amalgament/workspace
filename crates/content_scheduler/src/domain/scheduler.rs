//! Sending scheduled posts: ask each owner to approve, and send approved
//! posts at their time, once.
//!
//! A round ([`PostScheduler::round`]) does three things:
//! 1. Asks the owner of every newly scheduled (or changed) post for
//!    approval: a card in their inbox, bound to the post's exact terms,
//!    including the connected account each delivery goes through and the
//!    version of each media file (bound right before asking).
//! 2. Sends every due post whose approval comes back approved. The approval
//!    is used up by that answer, so of two replicas only one sends, and a
//!    post changed or canceled after approval never sends under the old
//!    approval (its terms no longer match, or it is no longer scheduled).
//!    A due post still waiting keeps waiting until its card runs out
//!    ([`APPROVAL_GRACE`] past its time), then fails as not approved. Each
//!    delivery goes out only through the approved account and with the
//!    approved media versions; if either changed it needs a new approval.
//! 3. Settles posts whose sender stopped mid-send, without sending again: a
//!    delivery that was being sent may have gone out, so it is marked
//!    unknown (the person checks the platform), and one never tried is
//!    marked not sent.
//!
//! Nothing goes out while the owner's `enable-content-scheduler` flag is
//! off ([`super::gate`]): it is read before asking, before claiming a due
//! post and again right before sending.
//!
//! Each delivery is kept as being sent before its call and settled right
//! after, so a stop at any point leaves a true record. Nothing is retried
//! on its own, so a post never goes out twice; an unknown delivery is sent
//! again only when the person confirms they checked the platform.

#[cfg(test)]
mod test;

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};

use super::gate::{ContentGate, InstalledGate};
use super::models::{
    ApprovalState, DeliveryError, DeliveryStatus, ErrorCategory, PostStatus, ScheduledPost,
};
use super::platforms::{Outgoing, Step, created_id, steps};
use super::ports::{
    ActionAnswer, AppCall, ApprovalAnswer, ApprovalAsk, MediaAnswer, MediaLibrary, PinAnswer,
    PostApprovals, PostRepo, SocialActions,
};

/// How long after its time a post may still be approved and sent.
pub const APPROVAL_GRACE: Duration = Duration::hours(1);

/// How long a send may take before it is taken as stopped.
pub const STALL_AFTER: Duration = Duration::minutes(20);

/// Most posts each step of a round handles; the rest wait for the next round.
pub const ROUND_LIMIT: u32 = 50;

/// Shown when a due post was never approved.
pub const NOT_APPROVED: &str =
    "It was not approved before its time passed, so it did not go out. Pick a new time to send it.";

/// Shown when the owner declined the card.
pub const DECLINED: &str = "The approval was declined, so it did not go out.";

/// Shown when the content scheduler was off for the owner past the post's
/// time.
pub const SWITCHED_OFF: &str =
    "Scheduled posts were switched off at its time, so it did not go out.";

/// Shown on a post when an account may have it already.
pub const CHECK_PLATFORM: &str = "An account may already have this post: the platform did not answer in time. Check it there before you retry; a retry asks you to confirm you checked.";

/// Shown on a delivery whose outcome is unknown.
pub const OUTCOME_UNKNOWN: &str = "The platform did not answer in time, so it may have gone out. Check the platform before you retry.";

/// Shown on a post when an account or a file changed since approval.
pub const APPROVE_AGAIN: &str = "An account or a file changed since you approved it, so that part did not go out. Retry to approve it again.";

/// Shown on a delivery whose connected account changed.
pub const ACCOUNT_CHANGED: &str = "This account was disconnected or replaced since you approved the post, so it did not go out. Retry to approve it again.";

/// Shown on a delivery whose media changed.
pub const MEDIA_CHANGED: &str = "A file changed since you approved the post, so it did not go out. Retry to approve the new version.";

/// Shown on a delivery that was never tried before sending stopped.
pub const NOT_SENT: &str =
    "Sending stopped before this account was tried; nothing went out. Retry to send it.";

/// Shown on a post whose sending stopped and nothing is unknown.
pub const STALLED: &str =
    "Sending stopped partway; the accounts not reached did not get it. Retry to send them.";

/// Shown when the platform refused a post.
pub const REFUSED: &str =
    "The platform refused the post. Open the account on the platform to see why, then retry.";

/// Shown when a call could not be made at all.
pub const NOT_REACHED: &str =
    "The account could not be reached, and nothing went out. Retry shortly.";

/// What a round did, for its span and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RoundReport {
    /// Approval cards asked for.
    pub asked: u32,
    /// Posts sent (every delivery posted).
    pub posted: u32,
    /// Posts that failed.
    pub failed: u32,
    /// Due posts still waiting for approval.
    pub waiting: u32,
}

/// Sends scheduled posts.
pub struct PostScheduler<Repo, Approvals, Actions, Media> {
    repo: Repo,
    approvals: Approvals,
    actions: Actions,
    media: Media,
    gate: Arc<dyn ContentGate>,
}

/// A failure that stops a round step, logged; the next round tries again.
#[derive(Debug, thiserror::Error)]
#[error("a scheduled-post round step failed")]
pub struct RoundError(rootcause::Report);

fn round_error<E: std::error::Error + Send + Sync + 'static>(error: E) -> RoundError {
    RoundError(rootcause::Report::new(error).into_dynamic())
}

/// The post changed under the sender.
#[derive(Debug, thiserror::Error)]
#[error("a post changed while it was being sent")]
struct Moved;

/// How one delivery ended.
enum Outcome {
    Posted(Option<String>),
    Failed(DeliveryError),
    NeedsApproval(DeliveryError),
    Unknown,
}

impl<Repo, Approvals, Actions, Media> PostScheduler<Repo, Approvals, Actions, Media>
where
    Repo: PostRepo,
    Approvals: PostApprovals,
    Actions: SocialActions,
    Media: MediaLibrary,
{
    /// Over its ports, gated by the process's installed gate.
    pub fn new(repo: Repo, approvals: Approvals, actions: Actions, media: Media) -> Self {
        Self {
            repo,
            approvals,
            actions,
            media,
            gate: Arc::new(InstalledGate),
        }
    }

    /// The same, gated by `gate` instead.
    #[must_use]
    pub fn with_gate(mut self, gate: Arc<dyn ContentGate>) -> Self {
        self.gate = gate;
        self
    }

    /// One round at `now`.
    #[tracing::instrument(
        name = "content.scheduler.round",
        skip_all,
        fields(asked, posted, failed, waiting)
    )]
    pub async fn round(&self, now: DateTime<Utc>) -> RoundReport {
        let mut report = RoundReport::default();
        let _ = self
            .ask_new(now, &mut report)
            .await
            .inspect_err(|error| tracing::warn!(?error, "could not ask for post approvals"));
        let _ = self
            .send_due(now, &mut report)
            .await
            .inspect_err(|error| tracing::warn!(?error, "could not send due posts"));
        let _ = self
            .fail_stalled(now, &mut report)
            .await
            .inspect_err(|error| tracing::warn!(?error, "could not settle stalled posts"));

        let span = tracing::Span::current();
        span.record("asked", report.asked);
        span.record("posted", report.posted);
        span.record("failed", report.failed);
        span.record("waiting", report.waiting);
        report
    }

    fn ask_for<'post>(
        &self,
        post: &'post ScheduledPost,
        terms: &'post serde_json::Value,
    ) -> ApprovalAsk<'post> {
        let at = post.scheduled_at.unwrap_or(post.updated_at);
        let local = at
            .with_timezone(&post.time_zone)
            .format("%b %-d, %Y %-I:%M %p %Z")
            .to_string();
        ApprovalAsk {
            user: &post.user_id,
            terms,
            summary: post.approval_summary(&local),
            until: at + APPROVAL_GRACE,
        }
    }

    /// Store `next` over `read` (the next revision); `None` when the post
    /// changed meanwhile.
    async fn store(
        &self,
        read: &ScheduledPost,
        mut next: ScheduledPost,
        now: DateTime<Utc>,
    ) -> Result<Option<ScheduledPost>, RoundError> {
        next.revision = read.revision + 1;
        next.updated_at = now;
        let saved = self
            .repo
            .update(&next, read.revision)
            .await
            .map_err(round_error)?;
        Ok(saved.then_some(next))
    }

    /// `post` with what its owner approves bound: each delivery's connected
    /// account and each media file's current version. `Err` with our
    /// message when one cannot be bound.
    async fn bind(
        &self,
        post: &ScheduledPost,
    ) -> Result<Result<ScheduledPost, String>, RoundError> {
        let mut bound = post.clone();
        for delivery in &mut bound.deliveries {
            if delivery.status != DeliveryStatus::Pending {
                continue;
            }
            let spec = delivery.platform.spec();
            match self
                .actions
                .account(&post.user_id, spec.toolkit)
                .await
                .map_err(round_error)?
            {
                Some(id) => delivery.connection_id = Some(id),
                None => {
                    return Ok(Err(format!(
                        "{} is not connected, so it was not sent for approval. Connect it, then retry.",
                        spec.label
                    )));
                }
            }
        }
        if !bound.content.media.is_empty() {
            match self
                .media
                .pin(&post.user_id, &bound.content.media)
                .await
                .map_err(round_error)?
            {
                PinAnswer::Pinned(media) => bound.content.media = media,
                PinAnswer::Refused(reason) => return Ok(Err(reason)),
            }
        }
        Ok(Ok(bound))
    }

    async fn ask_new(
        &self,
        now: DateTime<Utc>,
        report: &mut RoundReport,
    ) -> Result<(), RoundError> {
        for post in self.repo.unasked(ROUND_LIMIT).await.map_err(round_error)? {
            if !self.gate.enabled(&post.user_id).await {
                continue;
            }
            let bound = match self.bind(&post).await? {
                Ok(bound) => bound,
                Err(reason) => {
                    let mut next = post.clone();
                    next.status = PostStatus::Failed;
                    next.error = Some(reason);
                    if self.store(&post, next, now).await?.is_some() {
                        report.failed += 1;
                    }
                    continue;
                }
            };
            let terms = bound.approval_terms();
            let answer = self
                .approvals
                .ask(self.ask_for(&bound, &terms))
                .await
                .map_err(round_error)?;
            let mut next = bound;
            match answer {
                ApprovalAnswer::Approved => next.approval = ApprovalState::Approved,
                ApprovalAnswer::Waiting { id } => {
                    next.approval = ApprovalState::Waiting;
                    next.approval_id = Some(id);
                }
                ApprovalAnswer::Declined { id } => {
                    next.approval = ApprovalState::Declined;
                    next.approval_id = Some(id);
                    next.status = PostStatus::Failed;
                    next.error = Some(DECLINED.to_owned());
                }
            }
            if self.store(&post, next, now).await?.is_some() {
                report.asked += 1;
            }
        }
        Ok(())
    }

    async fn send_due(
        &self,
        now: DateTime<Utc>,
        report: &mut RoundReport,
    ) -> Result<(), RoundError> {
        for post in self.repo.due(now, ROUND_LIMIT).await.map_err(round_error)? {
            let at = post.scheduled_at.unwrap_or(now);
            if !self.gate.enabled(&post.user_id).await {
                // Off: nothing is asked or sent. Past its window it fails,
                // so turning the flag on later never sends a stale post.
                if now > at + APPROVAL_GRACE {
                    let mut next = post.clone();
                    next.status = PostStatus::Failed;
                    next.error = Some(SWITCHED_OFF.to_owned());
                    if self.store(&post, next, now).await?.is_some() {
                        report.failed += 1;
                    }
                }
                continue;
            }
            if post.approval != ApprovalState::Approved && now > at + APPROVAL_GRACE {
                let mut next = post.clone();
                next.status = PostStatus::Failed;
                next.error = Some(NOT_APPROVED.to_owned());
                if self.store(&post, next, now).await?.is_some() {
                    report.failed += 1;
                }
                continue;
            }
            if post.approval == ApprovalState::NotAsked {
                // Not bound and asked yet: the next round's first step does.
                report.waiting += 1;
                continue;
            }

            // Claim it first, so an edit or a cancel from now on is refused
            // and another replica skips it.
            let mut claimed = post.clone();
            claimed.status = PostStatus::Posting;
            let Some(claimed) = self.store(&post, claimed, now).await? else {
                continue;
            };

            let approved = match post.approval {
                ApprovalState::Approved => true,
                _ => {
                    let terms = post.approval_terms();
                    match self
                        .approvals
                        .ask(self.ask_for(&post, &terms))
                        .await
                        .map_err(round_error)
                    {
                        Ok(ApprovalAnswer::Approved) => true,
                        Ok(ApprovalAnswer::Waiting { id }) => {
                            let mut back = claimed.clone();
                            back.status = PostStatus::Scheduled;
                            back.approval = ApprovalState::Waiting;
                            back.approval_id = Some(id);
                            self.store(&claimed, back, now).await?;
                            report.waiting += 1;
                            false
                        }
                        Ok(ApprovalAnswer::Declined { id }) => {
                            let mut back = claimed.clone();
                            back.status = PostStatus::Failed;
                            back.approval = ApprovalState::Declined;
                            back.approval_id = Some(id);
                            back.error = Some(DECLINED.to_owned());
                            self.store(&claimed, back, now).await?;
                            report.failed += 1;
                            false
                        }
                        Err(error) => {
                            // Put it back to try next round.
                            let mut back = claimed.clone();
                            back.status = PostStatus::Scheduled;
                            self.store(&claimed, back, now).await?;
                            return Err(error);
                        }
                    }
                }
            };
            if !approved {
                continue;
            }

            // The flag again, right before anything goes out. The approval
            // was used up, so keep it on the post for when it is back on.
            if !self.gate.enabled(&post.user_id).await {
                let mut back = claimed.clone();
                back.status = PostStatus::Scheduled;
                back.approval = ApprovalState::Approved;
                self.store(&claimed, back, now).await?;
                continue;
            }

            let sent = self.send(claimed, now).await?;
            if sent.status == PostStatus::Failed {
                report.failed += 1;
            } else {
                report.posted += 1;
            }
        }
        Ok(())
    }

    /// Send every pending delivery of `claimed`, keeping each as being sent
    /// before its call and settled after it, and return the post settled.
    #[tracing::instrument(name = "content.scheduler.send", skip_all, fields(post_id = %claimed.id, deliveries = claimed.deliveries.len()))]
    async fn send(
        &self,
        claimed: ScheduledPost,
        now: DateTime<Utc>,
    ) -> Result<ScheduledPost, RoundError> {
        let mut post = claimed;
        post.approval = ApprovalState::Approved;
        let media = match self.media.resolve(&post.user_id, &post.content.media).await {
            Ok(MediaAnswer::Ready(files)) => Ok(files),
            Ok(MediaAnswer::Changed) => Err(Outcome::NeedsApproval(DeliveryError::new(
                ErrorCategory::MediaChanged,
                MEDIA_CHANGED,
            ))),
            Ok(MediaAnswer::Refused(reason)) => Err(Outcome::Failed(DeliveryError::new(
                ErrorCategory::MediaUnavailable,
                reason,
            ))),
            Err(error) => {
                tracing::warn!(?error, "could not read a post's media");
                Err(Outcome::Failed(DeliveryError::new(
                    ErrorCategory::MediaUnavailable,
                    "Its images or videos could not be read; try again shortly.",
                )))
            }
        };

        let user = post.user_id.clone();
        for index in 0..post.deliveries.len() {
            if post.deliveries[index].status != DeliveryStatus::Pending {
                continue;
            }
            let delivery = post.deliveries[index].clone();
            let prepared = match &media {
                Err(outcome) => Err(match outcome {
                    Outcome::NeedsApproval(error) => Outcome::NeedsApproval(error.clone()),
                    Outcome::Failed(error) => Outcome::Failed(error.clone()),
                    Outcome::Posted(_) | Outcome::Unknown => Outcome::Unknown,
                }),
                Ok(files) => match delivery.connection_id.as_deref() {
                    None => Err(Outcome::NeedsApproval(DeliveryError::new(
                        ErrorCategory::AccountChanged,
                        ACCOUNT_CHANGED,
                    ))),
                    Some(connection_id) => {
                        let outgoing = Outgoing {
                            text: post.content.text_for(delivery.platform),
                            title: post.content.title.as_deref(),
                            link: post.content.link.as_deref(),
                            destination: &delivery.destination,
                            media: files,
                        };
                        steps(delivery.platform, &outgoing)
                            .map(|steps| (connection_id.to_owned(), steps))
                            .map_err(|reason| {
                                Outcome::Failed(DeliveryError::new(ErrorCategory::Invalid, reason))
                            })
                    }
                },
            };
            let outcome = match prepared {
                Err(outcome) => outcome,
                Ok((connection_id, steps)) => {
                    // Keep that it is going out before the call: a stop from
                    // here on leaves it unknown, never pending.
                    let mut sending = post.clone();
                    sending.deliveries[index].status = DeliveryStatus::Sending;
                    sending.deliveries[index].attempts =
                        sending.deliveries[index].attempts.saturating_add(1);
                    post = self
                        .store(&post, sending, now)
                        .await?
                        .ok_or_else(|| round_error(Moved))?;
                    self.run(
                        &user,
                        delivery.platform.spec().toolkit,
                        &connection_id,
                        steps,
                    )
                    .await
                }
            };
            let mut settled = post.clone();
            let target = &mut settled.deliveries[index];
            match outcome {
                Outcome::Posted(external_id) => {
                    target.status = DeliveryStatus::Posted;
                    target.external_id = external_id;
                    target.error = None;
                    target.posted_at = Some(now);
                }
                Outcome::Failed(error) => {
                    target.status = DeliveryStatus::Failed;
                    target.error = Some(error);
                }
                Outcome::NeedsApproval(error) => {
                    target.status = DeliveryStatus::NeedsApproval;
                    target.error = Some(error);
                }
                Outcome::Unknown => {
                    target.status = DeliveryStatus::Unknown;
                    target.error = Some(DeliveryError::new(
                        ErrorCategory::OutcomeUnknown,
                        OUTCOME_UNKNOWN,
                    ));
                }
            }
            post = self
                .store(&post, settled, now)
                .await?
                .ok_or_else(|| round_error(Moved))?;
        }

        let mut settled = post.clone();
        settle(&mut settled);
        self.store(&post, settled, now)
            .await?
            .ok_or_else(|| round_error(Moved))
    }

    /// Run a publish's calls in order through `connection_id`.
    async fn run(
        &self,
        user: &macro_user_id::user_id::MacroUserIdStr<'static>,
        toolkit: &'static str,
        connection_id: &str,
        steps: Vec<Step>,
    ) -> Outcome {
        let last = steps.len().saturating_sub(1);
        let mut previous: Option<String> = None;
        for (index, mut step) in steps.into_iter().enumerate() {
            if let Some(field) = step.previous_id_into {
                let Some(id) = previous.take() else {
                    return Outcome::Failed(DeliveryError::new(
                        ErrorCategory::Refused,
                        "The platform did not return the media it was given; nothing was posted. Retry shortly.",
                    ));
                };
                step.arguments[field] = serde_json::Value::String(id);
            }
            let answer = self
                .actions
                .execute(AppCall {
                    user,
                    toolkit,
                    connection_id,
                    action: step.action,
                    arguments: &step.arguments,
                    metered: index == last,
                })
                .await;
            match answer {
                Ok(ActionAnswer::Done(data)) => previous = created_id(&data),
                Ok(ActionAnswer::Refused(error)) => return Outcome::Failed(error),
                Ok(ActionAnswer::AccountChanged) => {
                    return Outcome::NeedsApproval(DeliveryError::new(
                        ErrorCategory::AccountChanged,
                        ACCOUNT_CHANGED,
                    ));
                }
                // Only the last call publishes; an earlier one (a media
                // container) left nothing on the account.
                Ok(ActionAnswer::Unknown) if index == last => return Outcome::Unknown,
                Ok(ActionAnswer::Unknown) => {
                    return Outcome::Failed(DeliveryError::new(
                        ErrorCategory::Refused,
                        NOT_REACHED,
                    ));
                }
                Err(error) => {
                    tracing::warn!(?error, action = step.action, "a post's call was not made");
                    return Outcome::Failed(DeliveryError::new(
                        ErrorCategory::NotSent,
                        NOT_REACHED,
                    ));
                }
            }
        }
        Outcome::Posted(previous)
    }

    async fn fail_stalled(
        &self,
        now: DateTime<Utc>,
        report: &mut RoundReport,
    ) -> Result<(), RoundError> {
        for post in self
            .repo
            .stalled(now - STALL_AFTER, ROUND_LIMIT)
            .await
            .map_err(round_error)?
        {
            let mut next = post.clone();
            for delivery in &mut next.deliveries {
                match delivery.status {
                    // It was being sent: it may have gone out.
                    DeliveryStatus::Sending => {
                        delivery.status = DeliveryStatus::Unknown;
                        delivery.error = Some(DeliveryError::new(
                            ErrorCategory::OutcomeUnknown,
                            OUTCOME_UNKNOWN,
                        ));
                    }
                    DeliveryStatus::Pending => {
                        delivery.status = DeliveryStatus::Failed;
                        delivery.error = Some(DeliveryError::new(ErrorCategory::NotSent, NOT_SENT));
                    }
                    _ => {}
                }
            }
            settle(&mut next);
            if next.status == PostStatus::Failed && next.error.is_none() {
                next.error = Some(STALLED.to_owned());
            }
            if self.store(&post, next, now).await?.is_some() {
                report.failed += 1;
            }
        }
        Ok(())
    }
}

/// The post's status and message from its deliveries, once none is pending.
fn settle(post: &mut ScheduledPost) {
    let all_posted = post
        .deliveries
        .iter()
        .all(|delivery| delivery.status == DeliveryStatus::Posted);
    if all_posted {
        post.status = PostStatus::Posted;
        post.error = None;
        return;
    }
    post.status = PostStatus::Failed;
    post.error = if post.has_unknown() {
        Some(CHECK_PLATFORM.to_owned())
    } else if post
        .deliveries
        .iter()
        .any(|delivery| delivery.status == DeliveryStatus::NeedsApproval)
    {
        Some(APPROVE_AGAIN.to_owned())
    } else {
        None
    };
}
