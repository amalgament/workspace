//! Ingress service for sending notifications.
//!
//! This service handles the caller-facing side of notifications:
//! filtering recipients, persisting to DB, and publishing to the queue.

use crate::domain::item_preferences::is_direct_mention;
use crate::domain::models::email_notification_digest::BulkDigestStateMachine;
use crate::domain::models::queue_message::IngressQueueMessage;
use crate::domain::models::queue_message::{ConnGatewayNotification, QueueMessage};
use crate::domain::models::request::{
    GetNotificationsByEventItemIdsRequest, NotificationListFilters, NotificationStatus,
    SendNotificationRequest, UpdateNotificationsForEntitiesRequest, UpdateNotificationsRequest,
};
use crate::domain::models::{
    DisabledNotificationType, Notification, NotificationResult, NotificationStatusPayload,
    PatchDelete, UserNotificationRow,
};
use crate::domain::ports::{
    NoopNotificationRealtimePublisher, NotificationIngressQueue, NotificationQueue,
    NotificationRealtimePublisher, NotificationRepository,
};
use crate::domain::service::SendNotificationError;
use ::futures::future::join_all;
use macro_user_id::cowlike::CowLike;
use macro_user_id::user_id::MacroUserIdStr;
use model_entity::Entity;
use models_pagination::{CreatedAt, PaginateOn, Paginated, Query, TypeEraseCursor};
use rootcause::Report;
use rootcause::prelude::ResultExt;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Trait for sending notifications through the ingress service.
pub trait NotificationIngress: Send + Sync + 'static {
    /// Send a notification to the specified recipients.
    fn send_notification<
        'a,
        T: Notification + Clone + 'static,
        U: Serialize + Send + Sync + 'static,
    >(
        &'a self,
        req: SendNotificationRequest<'a, T, U>,
    ) -> impl Future<Output = Result<Option<NotificationResult<'a>>, Report<SendNotificationError>>> + Send;
}

/// Trait for reading and updating notifications.
///
/// This is separated from [`NotificationIngress`] because these operations
/// do not require the bulk-digest state machine.
pub trait NotificationReader: Send + Sync + 'static {
    /// Update notifications for a user and enqueue any required push notification clearing.
    fn update_notifications(
        &self,
        req: UpdateNotificationsRequest,
    ) -> impl Future<Output = Result<(), Report>> + Send;

    /// Update notifications and return the authoritative active rows owned by the user.
    fn update_notifications_and_return<T: DeserializeOwned + Send>(
        &self,
        req: UpdateNotificationsRequest,
    ) -> impl Future<Output = Result<Vec<UserNotificationRow<T>>, Report>> + Send;

    /// Update every active notification associated with any requested entity for a user.
    fn update_notifications_for_entities<T: DeserializeOwned + Send>(
        &self,
        req: UpdateNotificationsForEntitiesRequest,
    ) -> impl Future<Output = Result<Vec<UserNotificationRow<T>>, Report>> + Send;

    /// Get a user's non-deleted notifications, paginated.
    ///
    /// Returns at most `limit` (default 20, max 500) notifications matching
    /// the status filters, ordered by creation time descending.
    fn get_user_notifications<T: DeserializeOwned + Send>(
        &self,
        user_id: MacroUserIdStr<'_>,
        limit: Option<u32>,
        cursor: Query<Uuid, CreatedAt, ()>,
        filters: NotificationListFilters,
    ) -> impl Future<Output = Result<Paginated<UserNotificationRow<T>, String>, Report>> + Send;

    /// Get a user's non-deleted notifications filtered by event item IDs, paginated.
    fn get_user_notifications_by_event_item_ids<T: DeserializeOwned + Send>(
        &self,
        req: GetNotificationsByEventItemIdsRequest<'_>,
    ) -> impl Future<Output = Result<Paginated<UserNotificationRow<T>, String>, Report>> + Send;

    /// Get viewer-owned notifications grouped by entity, filtering before each limit.
    /// Defaults preserve the complete active edge. Metadata is deserialized from
    /// the event-type-tagged notification representation.
    fn get_entity_notifications_batch<T: DeserializeOwned + Send>(
        &self,
        user_id: MacroUserIdStr<'_>,
        entities: Vec<Entity<'static>>,
        query: crate::domain::models::entity_query::EntityNotificationQuery,
    ) -> impl Future<Output = Result<HashMap<Entity<'static>, Vec<UserNotificationRow<T>>>, Report>> + Send;

    /// Get a single user notification by ID.
    fn get_user_notification_by_id<T: DeserializeOwned + Send>(
        &self,
        user_id: MacroUserIdStr<'_>,
        notification_id: Uuid,
    ) -> impl Future<Output = Result<Option<UserNotificationRow<T>>, Report>> + Send;

    /// Soft-delete a single user notification.
    fn delete_user_notification(
        &self,
        user_id: MacroUserIdStr<'_>,
        notification_id: Uuid,
    ) -> impl Future<Output = Result<(), Report>> + Send;

    /// Soft-delete multiple user notifications.
    fn bulk_delete_user_notifications(
        &self,
        user_id: MacroUserIdStr<'_>,
        notification_ids: &[Uuid],
    ) -> impl Future<Output = Result<(), Report>> + Send;

    /// Get all disabled notification types for a user.
    fn get_disabled_notification_types(
        &self,
        user_id: MacroUserIdStr<'_>,
    ) -> impl Future<Output = Result<Vec<DisabledNotificationType>, Report>> + Send;

    /// Disable a notification type for a user.
    fn disable_notification_type(
        &self,
        user_id: MacroUserIdStr<'_>,
        type_name: &str,
    ) -> impl Future<Output = Result<(), Report>> + Send;

    /// Re-enable a notification type for a user.
    fn enable_notification_type(
        &self,
        user_id: MacroUserIdStr<'_>,
        type_name: &str,
    ) -> impl Future<Output = Result<(), Report>> + Send;
}

/// Service for sending notifications (ingress side).
///
/// Handles recipient filtering, DB persistence, and queue publishing.
/// Does NOT handle delivery - that's done by [`super::NotificationEgressService`].
pub struct NotificationIngressService<N, Q, S> {
    repository: N,
    queue: Q,
    state_machine_driver: S,
    service_name: &'static str,
}

impl<N, Q, S> NotificationIngress for NotificationIngressService<N, Q, S>
where
    N: NotificationRepository,
    Q: NotificationQueue,
    S: BulkDigestStateMachine,
{
    fn send_notification<'a, T: Notification + Clone, U: Serialize + Send + Sync + 'static>(
        &'a self,
        request: SendNotificationRequest<'a, T, U>,
    ) -> impl Future<Output = Result<Option<NotificationResult<'a>>, Report<SendNotificationError>>> + Send
    {
        self.send_notification_impl(request)
    }
}

impl<N, Q, S> NotificationIngressService<N, Q, S>
where
    N: NotificationRepository,
    Q: NotificationQueue,
    S: BulkDigestStateMachine,
{
    /// Create a new ingress service.
    pub fn new(repository: N, queue: Q, state_machine_driver: S) -> Self {
        Self {
            repository,
            queue,
            state_machine_driver,
            service_name: std::env!("CARGO_PKG_NAME"),
        }
    }

    /// Send a notification to the specified recipients.
    ///
    /// This method performs the following steps:
    /// 1. Filter recipients (remove sender, muted users, unsubscribed users)
    /// 2. Create notification in the database
    /// 3. Build and publish QueueMessage to SQS
    /// 4. Return result (delivery happens async via worker)
    async fn send_notification_impl<
        'a,
        T: Clone + Serialize + Send + Sync + 'static,
        U: Serialize + Send + Sync + 'static,
    >(
        &'a self,
        request: SendNotificationRequest<'a, T, U>,
    ) -> Result<Option<NotificationResult<'a>>, Report<SendNotificationError>> {
        let notification_id = request.uuid_to_write;
        let mut request = self
            .filter_recipients(request)
            .await
            .context(SendNotificationError::Other)?;

        let apns_collapse_key = request
            .build_apns
            .as_ref()
            .map(|apns| apns.attr.collapse_key.as_str());

        // Create notification in DB (with collapse key if APNS was built)
        let created = self
            .repository
            .create_notification(
                request.req.clone(),
                notification_id,
                self.service_name,
                apns_collapse_key,
            )
            .await
            .context(SendNotificationError::Other)?;

        // Completed publications and withdrawn notifications stay idempotent.
        let Some(n) = created else {
            if request.req.recipient_ids.is_empty() {
                return Ok(None);
            }
            return Ok(Some(NotificationResult {
                notification_id,
                notified_recipients: HashSet::new(),
            }));
        };

        // Do not alert again after a recipient has already acted on the stored notification.
        let n: Vec<_> = n
            .into_iter()
            .filter(|row| {
                row.state == crate::domain::models::NotificationState::Unseen
                    && row.deleted_at.is_none()
            })
            .collect();
        if n.is_empty() {
            self.repository
                .complete_notification_publication(notification_id)
                .await
                .context(SendNotificationError::Other)?;
            return Ok(Some(NotificationResult {
                notification_id,
                notified_recipients: HashSet::new(),
            }));
        }
        // A retry uses the original recipients, including when current filters changed.
        request.req.recipient_ids = n.iter().map(|row| row.owner_id.clone()).collect();
        let notified_recipients = request.req.recipient_ids.clone();
        let queue_messages = Self::build_queue_messages(notification_id, &request);

        // get the timestamp info back out of the db created values
        let first = n
            .first()
            .ok_or_else(|| rootcause::report!("create_notification returned empty Vec"))
            .context(SendNotificationError::Other)?;
        let (created_at, updated_at) = (first.created_at, first.updated_at);

        for result in join_all(
            n.into_iter()
                .map(|user_notif| self.state_machine_driver.ingest(user_notif)),
        )
        .await
        {
            if let Err(error) = result {
                tracing::warn!(error = ?error, "failed to apply email digest decision");
            }
        }

        self.queue
            .publish(
                queue_messages
                    .into_iter()
                    .map(|msg| msg.with_timestamps(created_at, updated_at))
                    .collect(),
            )
            .await
            .context(SendNotificationError::Other)?;

        self.repository
            .complete_notification_publication(notification_id)
            .await
            .context(SendNotificationError::Other)?;

        // Return result (delivery happens async)
        Ok(Some(NotificationResult {
            notification_id,
            notified_recipients,
        }))
    }

    /// Filter recipients based on:
    /// - Sender (sender cannot receive their own notification)
    /// - Muted notifications
    /// - Unsubscribed from item (a mentions-only preference lets direct mentions through)
    async fn filter_recipients<'a, T, U>(
        &self,
        req: SendNotificationRequest<'a, T, U>,
    ) -> Result<SendNotificationRequest<'a, T, U>, Report> {
        let recipient_ids: Vec<_> = req.req.recipient_ids.iter().map(CowLike::copied).collect();
        let notification_type = req.req.notification.tag.as_ref();

        // Fetch all filter data upfront
        let (muted_users, unsubscribed_users, type_disabled_users) = tokio::try_join!(
            self.repository.get_muted_users(&recipient_ids),
            self.repository.get_unsubscribed_users(
                &req.req.notification_entity.entity_id,
                is_direct_mention(notification_type),
                &recipient_ids
            ),
            self.repository
                .get_users_with_type_disabled(notification_type, &recipient_ids),
        )?;

        let (out, _excluded) =
            req.update_recipients(muted_users, unsubscribed_users, type_disabled_users);
        Ok(out)
    }

    /// Build queue messages for each delivery channel.
    ///
    /// - `send_conn_gateway`: Creates a single message for all recipients (1:M)
    /// - `build_email`: Creates one message per recipient (1:1)
    fn build_queue_messages<'a, T: Clone, U>(
        notification_id: Uuid,
        notification: &SendNotificationRequest<'a, T, U>,
    ) -> Vec<QueueMessage<'a, T>> {
        let mut messages = Vec::new();
        let typename = &notification.req.notification.tag;

        // Connection gateway: 1:M (single message for all recipients)
        if notification.send_conn_gateway {
            messages.push(QueueMessage::new_from_conn_gateway(
                ConnGatewayNotification::clone_from_request(notification_id, notification),
            ));
        }

        // Email: 1:1 (one message per recipient)
        if let Some(ref build_email) = notification.build_email {
            for recipient in &notification.req.recipient_ids {
                let email_content = build_email.clone();
                messages.push(QueueMessage::new_from_email(
                    email_content.with_recipient(recipient.clone()),
                    typename,
                ));
            }
        }

        messages
    }

    /// Process a type-erased notification request from the ingress queue.
    ///
    /// This accepts `serde_json::Value` types (deserialized from the ingress
    /// queue) and calls `send_notification_impl` directly, bypassing the
    /// `T: Notification` trait bound on the public trait method.
    pub async fn process_from_queue<'a>(
        &'a self,
        request: SendNotificationRequest<'a, serde_json::Value, serde_json::Value>,
    ) -> Result<Option<NotificationResult<'a>>, Report<SendNotificationError>> {
        self.send_notification_impl(request).await
    }
}

/// A lightweight [`NotificationIngress`] implementation that serializes
/// the request and publishes to an ingress queue.
///
/// Callers only need a queue client — no database, Redis, or state-machine
/// dependencies. A worker in `notification_service` picks up messages from
/// this queue and processes them through [`NotificationIngressService`].
///
/// `send_notification` always returns `Ok(None)` because the actual
/// processing is deferred to the worker.
#[derive(Clone)]
pub struct SqsNotificationIngress<Q> {
    /// the inner queue
    pub queue: Q,
}

impl<Q: NotificationIngressQueue> NotificationIngress for SqsNotificationIngress<Q> {
    async fn send_notification<
        'a,
        T: Notification + Clone,
        U: Serialize + Send + Sync + 'static,
    >(
        &'a self,
        req: SendNotificationRequest<'a, T, U>,
    ) -> Result<Option<NotificationResult<'a>>, Report<SendNotificationError>> {
        let message =
            IngressQueueMessage::from_request(&req).context(SendNotificationError::Other)?;
        self.queue
            .publish(message)
            .await
            .context(SendNotificationError::Other)?;
        Ok(None)
    }
}

/// Service for reading and updating notifications.
///
/// Handles notification queries, status updates, and deletion.
/// Does not require a bulk-digest state machine.
pub struct NotificationReaderService<N, R = NoopNotificationRealtimePublisher> {
    /// Notification repository.
    pub repository: N,
    /// Realtime update publisher.
    pub realtime: R,
}

impl<N, R> NotificationReaderService<N, R>
where
    N: NotificationRepository,
    R: NotificationRealtimePublisher,
{
    /// Update notification status for a user and publish the realtime status change.
    #[tracing::instrument(err, skip(self))]
    async fn update_notifications_impl<T: DeserializeOwned + Send>(
        &self,
        req: UpdateNotificationsRequest<'_>,
    ) -> Result<Vec<UserNotificationRow<T>>, Report> {
        let changed = match &req.status {
            NotificationStatus::Seen => {
                self.repository
                    .mark_notifications_seen(req.user_id.copied(), req.notification_ids)
                    .await?
            }
            NotificationStatus::Done(done) => {
                self.repository
                    .mark_notifications_done(&req.user_id, req.notification_ids, *done)
                    .await?
            }
            NotificationStatus::Reopen { unseen } => {
                self.repository
                    .reopen_notifications(&req.user_id, req.notification_ids, unseen)
                    .await?
            }
        };

        if !changed.is_empty() {
            let updates = changed
                .iter()
                .map(|notification| PatchDelete::Patch {
                    diff: Cow::Borrowed(notification),
                })
                .collect();
            let payload = NotificationStatusPayload::UserNotifications {
                user: req.user_id.copied(),
                updates,
            };
            if let Err(err) = self.realtime.publish_updates(&payload).await {
                tracing::warn!(error = ?err, "failed to publish notification status realtime update");
            }
        }

        deserialize_updated_notifications(changed)
    }
}

/// Deserialize updated rows from their persisted event-tagged metadata representation.
fn deserialize_updated_notifications<T: DeserializeOwned>(
    notifications: Vec<UserNotificationRow<serde_json::Value>>,
) -> Result<Vec<UserNotificationRow<T>>, Report> {
    Ok(notifications
        .into_iter()
        .filter_map(|notification| {
            let notification_id = notification.notification_id;
            let notification_event_type = notification.notification_event_type.clone();
            match notification.into_tagged().deserialize_metadata::<T>() {
                Ok(notification) => Some(notification),
                Err(error) => {
                    tracing::warn!(
                        error = ?error,
                        %notification_id,
                        notification_event_type,
                        "skipping updated notification with invalid metadata"
                    );
                    None
                }
            }
        })
        .collect())
}

impl<N, R> NotificationReader for NotificationReaderService<N, R>
where
    N: NotificationRepository,
    R: NotificationRealtimePublisher,
{
    async fn update_notifications(
        &self,
        req: UpdateNotificationsRequest<'_>,
    ) -> Result<(), Report> {
        self.update_notifications_impl::<serde_json::Value>(req)
            .await
            .map(|_| ())
    }

    #[tracing::instrument(err, skip(self))]
    async fn update_notifications_and_return<T: DeserializeOwned + Send>(
        &self,
        req: UpdateNotificationsRequest<'_>,
    ) -> Result<Vec<UserNotificationRow<T>>, Report> {
        self.update_notifications_impl(req).await
    }

    #[tracing::instrument(err, skip(self))]
    async fn update_notifications_for_entities<T: DeserializeOwned + Send>(
        &self,
        req: UpdateNotificationsForEntitiesRequest<'_>,
    ) -> Result<Vec<UserNotificationRow<T>>, Report> {
        let notification_ids = self
            .repository
            .get_notification_ids_for_entities(req.user_id.copied(), &req.entities, &req.status)
            .await?;

        if notification_ids.is_empty() {
            return Ok(Vec::new());
        }

        self.update_notifications_impl(UpdateNotificationsRequest {
            user_id: req.user_id,
            notification_ids: &notification_ids,
            status: req.status,
        })
        .await
    }

    #[tracing::instrument(err, skip(self))]
    async fn get_user_notifications<T: DeserializeOwned + Send>(
        &self,
        user_id: MacroUserIdStr<'_>,
        limit: Option<u32>,
        cursor: Query<Uuid, CreatedAt, ()>,
        filters: NotificationListFilters,
    ) -> Result<Paginated<UserNotificationRow<T>, String>, Report> {
        let limit = limit.unwrap_or(20).min(500);

        let rows = self
            .repository
            .get_user_notifications::<T>(user_id, limit, cursor, filters)
            .await?;

        let paginated = rows
            .into_iter()
            .paginate_on(limit as usize, CreatedAt)
            .into_page()
            .type_erase();

        Ok(paginated)
    }

    #[tracing::instrument(err, skip(self))]
    async fn get_user_notifications_by_event_item_ids<T: DeserializeOwned + Send>(
        &self,
        req: GetNotificationsByEventItemIdsRequest<'_>,
    ) -> Result<Paginated<UserNotificationRow<T>, String>, Report> {
        let limit = req.limit.unwrap_or(20).min(500);

        let rows = self
            .repository
            .get_user_notifications_by_event_item_ids::<T>(
                req.user_id,
                req.event_item_ids,
                limit,
                req.cursor,
                req.filters,
            )
            .await?;

        let paginated = rows
            .into_iter()
            .paginate_on(limit as usize, CreatedAt)
            .into_page()
            .type_erase();

        Ok(paginated)
    }

    #[tracing::instrument(err, skip(self, user_id))]
    async fn get_entity_notifications_batch<T: DeserializeOwned + Send>(
        &self,
        user_id: MacroUserIdStr<'_>,
        entities: Vec<Entity<'static>>,
        query: crate::domain::models::entity_query::EntityNotificationQuery,
    ) -> Result<HashMap<Entity<'static>, Vec<UserNotificationRow<T>>>, Report> {
        query.validate()?;
        Ok(self
            .repository
            .get_entity_notifications_batch(user_id, entities, query)
            .await?
            .into_iter()
            .map(|(entity, notifications)| {
                let notifications = notifications
                    .into_iter()
                    .filter_map(|notification| {
                        let notification_id = notification.notification_id;
                        let notification_event_type = notification.notification_event_type.clone();
                        match notification.into_tagged().deserialize_metadata::<T>() {
                            Ok(notification) => Some(notification),
                            Err(error) => {
                                tracing::warn!(
                                    error = ?error,
                                    %notification_id,
                                    notification_event_type,
                                    entity_type = ?entity.entity_type,
                                    entity_id = %entity.entity_id,
                                    "skipping notification with invalid metadata"
                                );
                                None
                            }
                        }
                    })
                    .collect();

                (entity, notifications)
            })
            .collect())
    }

    #[tracing::instrument(err, skip(self))]
    async fn get_user_notification_by_id<T: DeserializeOwned + Send>(
        &self,
        user_id: MacroUserIdStr<'_>,
        notification_id: Uuid,
    ) -> Result<Option<UserNotificationRow<T>>, Report> {
        self.repository
            .get_user_notification_by_id::<T>(user_id, notification_id)
            .await
    }

    #[tracing::instrument(err, skip(self))]
    async fn delete_user_notification(
        &self,
        user_id: MacroUserIdStr<'_>,
        notification_id: Uuid,
    ) -> Result<(), Report> {
        self.repository
            .delete_user_notification(user_id, notification_id)
            .await
    }

    #[tracing::instrument(err, skip(self))]
    async fn bulk_delete_user_notifications(
        &self,
        user_id: MacroUserIdStr<'_>,
        notification_ids: &[Uuid],
    ) -> Result<(), Report> {
        self.repository
            .bulk_delete_user_notifications(user_id, notification_ids)
            .await
    }

    #[tracing::instrument(err, skip(self))]
    async fn get_disabled_notification_types(
        &self,
        user_id: MacroUserIdStr<'_>,
    ) -> Result<Vec<DisabledNotificationType>, Report> {
        self.repository
            .get_disabled_notification_types(user_id)
            .await
    }

    #[tracing::instrument(err, skip(self))]
    async fn disable_notification_type(
        &self,
        user_id: MacroUserIdStr<'_>,
        type_name: &str,
    ) -> Result<(), Report> {
        self.repository
            .disable_notification_type(user_id, type_name)
            .await
    }

    #[tracing::instrument(err, skip(self))]
    async fn enable_notification_type(
        &self,
        user_id: MacroUserIdStr<'_>,
        type_name: &str,
    ) -> Result<(), Report> {
        self.repository
            .enable_notification_type(user_id, type_name)
            .await
    }
}
