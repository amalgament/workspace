//! Email notification digest decision logic.
//!
//! This module implements a state machine for determining whether to send
//! email notifications, following the decision flow:
//! 1. Check if notification type is blocked (e.g., new_email notifications)
//! 2. Check if user has a Macro account
//! 3. If no account: decide between single send (for invites) or batch send
//! 4. If account exists: check whether the user was online recently

use crate::domain::models::{
    Notification, NotificationTypeName, UserNotificationRow,
    email_notification_digest::ports::{DigestBatcher, LastOnlineChecker, UserExistenceChecker},
};
use either::Either;
use macro_user_id::cowlike::CowLike;
use rootcause::Report;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, sync::Arc, time::Duration};

/// Port traits for external dependencies (user existence, last-online checks).
pub mod ports;

#[cfg(test)]
mod test;

/// Send as part of a batched digest email (collected over a 24-hour window).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BatchSend<T>(T);

impl<T> BatchSend<T> {
    /// Consume self and return the inner value.
    pub fn into_inner(self) -> T {
        self.0
    }
}

#[cfg(test)]
impl<T> BatchSend<T> {
    /// Wrap an inner value.
    pub(crate) fn from_inner(inner: T) -> Self {
        Self(inner)
    }
}

/// Do not send an email for this notification.
pub struct DontSend(());

#[cfg(test)]
impl DontSend {
    /// Create a new `DontSend` value (test-only).
    pub(crate) fn new() -> Self {
        Self(())
    }
}

struct NotificationSet(HashSet<&'static str>);

/// trait used to create a set of notifications.
/// implemented by [EmailBlockList]
pub trait NotificationSetBuilder {
    /// create a new instance of self, blocking notifications of a specific value
    /// from being sent via email digest
    fn new<T: Notification>() -> Self;

    /// append another value to the block list
    fn append<T: Notification>(self) -> Self;
}

impl NotificationSetBuilder for NotificationSet {
    /// create a new instance of self, blocking notifications of a specific value
    /// from being sent via email digest
    fn new<T: Notification>() -> Self {
        Self([T::TYPE_NAME].into())
    }

    /// append another value to the block list
    fn append<T: Notification>(mut self) -> Self {
        self.0.insert(T::TYPE_NAME);
        self
    }
}

impl NotificationSet {
    fn is_member(&self, typename: &NotificationTypeName) -> bool {
        self.0.contains(typename.as_ref())
    }
}

#[cfg_attr(feature = "docs", aquamarine::aquamarine)]
/// A set of notification types that should never trigger email notifications.
///
/// For example, `new_email` notifications are blocked since users already
/// received the email in their inbox.
///
/// # Decision Flow
///
/// ```mermaid
/// flowchart TD
///     Start["Send email for notification?"]
///     IsNewEmail{"Is new_email notification?"}
///     HasAccount{"Has Macro account?"}
///     IsOnline{"Online recently?"}
///
///     DontSend(["DON'T SEND"]):::red
///     BatchSend(["BATCH SEND"]):::blue
///
///     Start --> IsNewEmail
///     IsNewEmail -->|NO| HasAccount
///     IsNewEmail -->|YES| DontSend
///
///     HasAccount -->|YES| IsOnline
///     HasAccount -->|NO| DontSend
///
///     IsOnline -->|YES| DontSend
///     IsOnline -->|NO| BatchSend
///
///     classDef red fill:#8B0000,stroke:#FF6B6B,color:#fff
///     classDef blue fill:#00008B,stroke:#6495ED,color:#fff
/// ```
pub struct EmailBlockList(NotificationSet);

impl NotificationSetBuilder for EmailBlockList {
    fn new<T: Notification>() -> Self {
        Self(NotificationSet::new::<T>())
    }

    fn append<T: Notification>(self) -> Self {
        Self(NotificationSet::append::<T>(self.0))
    }
}

impl EmailBlockList {
    /// Check if a notification type is allowed to trigger an email.
    ///
    /// Returns [`Decision::DontSend`] if the notification type is blocked,
    /// or [`Decision::Next`] with an [`AllowedNotification`] to continue the flow.
    pub fn notification_is_allowed<T>(
        &self,
        notif: UserNotificationRow<Arc<T>>,
    ) -> Either<AllowedNotification<T>, DontSend> {
        match self.0.is_member(&notif.dangerous_get_typename()) {
            true => Either::Right(DontSend(())),
            false => Either::Left(AllowedNotification { inner: notif }),
        }
    }
}

/// A notification that has passed the block-list check and may proceed through the state machine.
pub struct AllowedNotification<T> {
    inner: UserNotificationRow<Arc<T>>,
}

/// State indicating the notification recipient has a Macro account.
///
/// Next step: check whether the user was online recently.
pub struct AccountExists<T> {
    prev: AllowedNotification<T>,
}

impl<T> AllowedNotification<T> {
    /// Check if the notification recipient has a Macro account.
    ///
    /// Returns [`AccountExists`] if the user has an account (check online status next),
    /// or [`DontSend`] if they don't (no account means skip email entirely).
    pub async fn check_user_existence(
        self,
        checker: &impl UserExistenceChecker,
    ) -> Result<Either<AccountExists<T>, DontSend>, Report> {
        let owner = self.inner.owner_id.copied();
        match checker.user_exists(owner).await {
            Ok(true) => Ok(Either::Left(AccountExists { prev: self })),
            Ok(false) => Ok(Either::Right(DontSend(()))),
            Err(e) => Err(e),
        }
    }
}

impl<T> AccountExists<T> {
    /// check if the user has been logged in more recently than the threshold for notifications
    /// If the user has been online within the time window then we do not send email notifications.
    /// If the user has not been online within the threshold then we queue the notification for batch delivery
    pub async fn check_last_online_time(
        self,
        checker: &impl LastOnlineChecker,
        threshold: Duration,
    ) -> Result<Either<BatchSend<UserNotificationRow<Arc<T>>>, DontSend>, Report> {
        let last_online = checker
            .last_online_checker(self.prev.inner.owner_id.copied())
            .await?;
        Ok(match last_online.cmp(&threshold) {
            std::cmp::Ordering::Less | std::cmp::Ordering::Equal => Either::Right(DontSend(())),
            std::cmp::Ordering::Greater => Either::Left(BatchSend(self.prev.inner)),
        })
    }
}

/// Port for driving the bulk-digest state machine to an initial decision.
///
/// This abstracts the concrete [`StateMachineDriverA`] so callers only depend on the capability,
/// not the specific implementation or its generic adapter parameters.
pub trait BulkDigestStateMachine: Send + Sync + 'static {
    /// Given an input notification, drive the state machine to an initial decision.
    ///
    /// See [`StateMachineDecisionA`] for the possible outcomes.
    fn ingest<T: Serialize + Send + Sync + 'static>(
        &self,
        notif: UserNotificationRow<Arc<T>>,
    ) -> impl Future<Output = Result<StateMachineDecisionA, Report>> + Send;
}

/// a struct which is able to drive the state machine to a decision on a given notification
/// This state machine does not model the entire decision tree because it runs at a place in the program
/// where not all actions have been taken yet.
pub struct StateMachineDriverA<U, O, B> {
    /// Adapter which implements [UserExistenceChecker].
    pub user_checker: U,
    /// Adapter which implements [LastOnlineChecker].
    pub online_checker: O,
    /// Adapter which allows inserting a notification for bulk digest email.
    /// Implements [DigestBatcher].
    pub digest_batcher: B,
    /// The blocklist for notifications which are never forwarded to bulk.
    pub block_list: EmailBlockList,
    /// The window of time in which the digest emails are collected for before sending.
    pub digest_window: Duration,
    /// The duration for how recently a user has been online.
    /// Used to abort sending a bulk email if the user is below the threshold.
    pub online_duration_threshold: Duration,
}

impl<U, O, B> StateMachineDriverA<U, O, B> {
    /// Create a new instance with the default time windows (24-hour digest, 60 min online).
    pub fn new_with_defaults(
        user_checker: U,
        online_checker: O,
        digest_batcher: B,
        block_list: EmailBlockList,
    ) -> Self {
        Self {
            user_checker,
            online_checker,
            digest_batcher,
            block_list,
            digest_window: std::time::Duration::from_hours(24),
            online_duration_threshold: std::time::Duration::from_mins(60),
        }
    }
}

/// the initial decision created during notification ingress
pub enum StateMachineDecisionA {
    /// we will not send a batch email
    DontSend(DontSend),
    /// we already queued a batch email to send
    BatchWasQueued(BatchSend<()>),
}

impl<U, O, B> StateMachineDriverA<U, O, B>
where
    U: UserExistenceChecker,
    O: LastOnlineChecker,
    B: DigestBatcher,
{
    /// given an input notification, drive the state machine to an initial decision about the notification.
    /// This attempts to handle as many cases internally as possible although the caller is responsible for picking up certain decisions.
    /// See [StateMachineInitialDecision] for more info.
    pub async fn ingest<T: Serialize>(
        &self,
        notif: UserNotificationRow<Arc<T>>,
    ) -> Result<StateMachineDecisionA, Report> {
        let allowed = match self.block_list.notification_is_allowed(notif) {
            Either::Left(l) => l,
            Either::Right(r) => {
                return Ok(StateMachineDecisionA::DontSend(r));
            }
        };
        let last_online = match allowed.check_user_existence(&self.user_checker).await? {
            Either::Left(l) => {
                l.check_last_online_time(&self.online_checker, self.online_duration_threshold)
                    .await?
            }
            Either::Right(r) => {
                return Ok(StateMachineDecisionA::DontSend(r));
            }
        };
        Ok(match last_online {
            Either::Left(l) => {
                StateMachineDecisionA::BatchWasQueued(self.inner_store_batch(l).await?)
            }
            Either::Right(r) => StateMachineDecisionA::DontSend(r),
        })
    }

    async fn inner_store_batch<T: Serialize>(
        &self,
        batch: BatchSend<UserNotificationRow<Arc<T>>>,
    ) -> Result<BatchSend<()>, Report> {
        let notif = batch
            .0
            .map(|v| serde_json::to_value(&*v).expect("serialize cannot fail"));
        let () = self
            .digest_batcher
            .add_to_digest(&notif, self.digest_window)
            .await?;
        Ok(BatchSend(()))
    }
}

impl<U, O, B> BulkDigestStateMachine for StateMachineDriverA<U, O, B>
where
    U: UserExistenceChecker,
    O: LastOnlineChecker,
    B: DigestBatcher,
{
    fn ingest<T: Serialize + Send + Sync + 'static>(
        &self,
        notif: UserNotificationRow<Arc<T>>,
    ) -> impl Future<Output = Result<StateMachineDecisionA, Report>> + Send {
        self.ingest(notif)
    }
}
