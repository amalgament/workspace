//! Egress service for delivering notifications.
//!
//! This service handles the worker-facing side of notifications:
//! consuming from the queue and delivering via realtime and email.

use crate::domain::models::email_notification_digest::ports::{
    ClaimResult, DigestBatch, DigestBatcher,
};
use crate::domain::models::queue_message::{
    ConnGatewayNotification, DeliveryFailure, DeliverySuccess, EmailCreateBundle,
    EmailNotification, NotificationChannel, QueueMessage,
};
use crate::domain::models::{NotificationExtEmail, NotificationTypeName, RateLimitResult};
use crate::domain::ports::{
    EmailSender, NotificationEgress, NotificationQueue, NotificationRepository, RateLimitService,
    RealtimeSender,
};
use cowlike::CowLike;
use futures::stream::{FuturesUnordered, StreamExt};
use macro_user_id::user_id::MacroUserIdStr;
use rootcause::prelude::ResultExt;
use rootcause::{Report, report};
use std::time::Duration;

/// Maximum time to wait for a single notification delivery before timing out.
pub(crate) const DELIVERY_TIMEOUT: Duration = Duration::from_secs(15);

/// Service for delivering notifications (egress side).
///
/// Handles consuming from queue and delivering via realtime and email.
pub struct NotificationEgressService<Q, N, RT, E, R, D> {
    /// Queue for receiving notification messages.
    pub queue: Q,
    /// Notification repository for DB operations.
    pub repository: N,
    /// Realtime notification sender.
    pub realtime: RT,
    /// Email sender.
    pub email: E,
    /// Rate limiter.
    pub rate_limiter: R,
    /// Digest batcher for claiming ready email digests.
    pub digest_batcher: D,
}

impl<Q, N, RT, E, R, D> NotificationEgressService<Q, N, RT, E, R, D>
where
    Q: NotificationQueue,
    N: NotificationRepository,
    RT: RealtimeSender,
    E: EmailSender,
    R: RateLimitService,
    D: DigestBatcher,
{
    /// Deliver a notification from a queue message.
    ///
    /// Processes the delivery chain, attempting each channel and falling back
    /// on failure. Returns a list of results for each delivery attempt.
    ///
    /// If a rate limit is configured and exceeded, returns an empty list (no delivery).
    #[tracing::instrument(ret, skip_all, fields(message_type = message.message_type()))]
    pub async fn deliver_notification(
        &self,
        message: QueueMessage<'static, serde_json::Value>,
    ) -> Vec<Result<DeliverySuccess, Report<DeliveryFailure>>> {
        let access_request = message.message_type() == "entity_access_requested";
        let message_type = message.message_type().to_owned();
        let content = message.into_inner();
        if access_request {
            let notification_id = match &content {
                NotificationChannel::ConnGateway(conn) => conn.notif.notification_id,
                NotificationChannel::Email(_) => {
                    return vec![Err(report!("access requests do not use email delivery")
                        .context(DeliveryFailure::Other))];
                }
            };
            match self
                .repository
                .notification_is_withdrawn(notification_id)
                .await
            {
                Ok(true) => return Vec::new(),
                Ok(false) => {}
                Err(error) => return vec![Err(error.context(DeliveryFailure::Other))],
            }
        }

        let result = match content {
            NotificationChannel::ConnGateway(ref conn) => self
                .deliver_conn_gateway(conn)
                .await
                .context(DeliveryFailure::Other),
            NotificationChannel::Email(email) => self.deliver_email(&message_type, email).await,
        };

        vec![result]
    }

    /// Deliver via connection gateway (WebSocket).
    async fn deliver_conn_gateway(
        &self,
        conn: &ConnGatewayNotification<'static, serde_json::Value>,
    ) -> Result<DeliverySuccess, Report> {
        self.realtime
            .send_notifications(&conn.recipients, &conn.notif)
            .await?;
        Ok(DeliverySuccess::ConnGateway)
    }

    /// Deliver via email.
    async fn deliver_email(
        &self,
        notification_type: &str,
        email: EmailNotification<'static>,
    ) -> Result<DeliverySuccess, Report<DeliveryFailure>> {
        let EmailNotification {
            content,
            to: recipient,
            rate_limit_config,
            rate_limit_key,
        } = email;

        let ticket = self
            .rate_limiter
            .check_rate_limit(rate_limit_key, rate_limit_config)
            .await
            .context(DeliveryFailure::Other)?;

        let ticket_ok = match ticket {
            RateLimitResult::Err(exceeded) => {
                return Err(report!(
                    "Rate limit key was exceeded. Current count is {} but max count is {}",
                    exceeded.current_count,
                    exceeded.max_count
                )
                .context(DeliveryFailure::RateLimit(exceeded)));
            }
            RateLimitResult::Ok(ticket) => ticket,
        };

        if let Err(e) = self
            .email
            .send_email(recipient.clone(), notification_type, &content)
            .await
            .inspect_err(|e| {
                // The subject can carry the sender's name, so the type identifies the email.
                tracing::error!(
                    error = ?e,
                    recipient = %recipient,
                    notification_type,
                    "Email delivery failed"
                );
            })
        {
            let _ = self
                .rate_limiter
                .rollback_ticket(ticket_ok)
                .await
                .inspect_err(|e| {
                    tracing::error!(error=?e, "Failed to rollback rate limit after email failure");
                });
            return Err(e.context(DeliveryFailure::Other));
        }

        Ok(DeliverySuccess::Email)
    }
}

impl<Q, N, RT, E, R, D> NotificationEgress for NotificationEgressService<Q, N, RT, E, R, D>
where
    Q: NotificationQueue,
    N: NotificationRepository,
    RT: RealtimeSender,
    E: EmailSender,
    R: RateLimitService,
    D: DigestBatcher,
{
    #[tracing::instrument(ret, skip(self))]
    async fn poll_and_deliver(&self) -> Vec<Result<DeliverySuccess, Report>> {
        let messages = match self.queue.receive_messages().await {
            Ok(msgs) => msgs,
            Err(e) => {
                return vec![Err(e)];
            }
        };

        let mut results = Vec::new();

        // Deliver all messages concurrently
        let delivery_futures: FuturesUnordered<_> = messages
            .into_iter()
            .map(async |message| {
                let receipt_handle = message.receipt_handle;
                let delivery_results = match tokio::time::timeout(
                    DELIVERY_TIMEOUT,
                    self.deliver_notification(message.body),
                )
                .await
                {
                    Ok(x) => x,
                    Err(_) => {
                        tracing::warn!("Notification egress task timed out");
                        vec![Err(report!(DeliveryFailure::Timeout))]
                    }
                };
                (receipt_handle, delivery_results)
            })
            .collect();

        let outcomes: Vec<_> = delivery_futures.collect().await;

        for (receipt_handle, delivery_results) in outcomes {
            let any_succeeded = delivery_results.iter().any(Result::is_ok);
            let rate_limited = delivery_results.iter().any(|e| {
                matches!(
                    e.as_ref().map_err(Report::current_context),
                    Err(DeliveryFailure::RateLimit(_))
                )
            });

            // Delete from the queue if any delivery succeeded or delivery was rejected
            // by the rate limit. Rate-limit rejection is terminal; retrying the same
            // notification would only deliver stale notifications after the limit
            // window expires.
            if (any_succeeded || rate_limited)
                && let Err(e) = self.queue.delete_message(&receipt_handle).await
            {
                results.push(Err(e))
            }

            for result in delivery_results {
                results.push(result.map_err(Report::from));
            }
        }

        results
    }

    // #[tracing::instrument(err, skip(self))]
    async fn poll_email_digests<
        'a,
        T: NotificationExtEmail,
        F: Fn(DigestBatch) -> Result<T, Report> + Send + Sync + 'static,
    >(
        &'a self,
        f: &'a F,
    ) -> Result<ClaimResult<()>, Report> {
        let mut batch =
            match tokio::time::timeout(DELIVERY_TIMEOUT, self.digest_batcher.claim_ready_digest())
                .await
                .context("Dequeing redis batch exceeded timeout")??
            {
                ClaimResult::Ready(batch) => batch,
                v @ ClaimResult::Empty | v @ ClaimResult::Wait(_) => return Ok(v.map(|_| ())),
            };

        let recipient: MacroUserIdStr<'static> = batch.user_id.clone();
        let notification_ids: Vec<_> = batch
            .notifications
            .iter()
            .map(|notification| notification.notification_id)
            .collect();
        let eligible_notification_ids = self
            .repository
            .get_digest_eligible_notification_ids(recipient.copied(), &notification_ids)
            .await?;
        let original_count = batch.notifications.len();
        batch.notifications.retain(|notification| {
            eligible_notification_ids.contains(&notification.notification_id)
        });

        if batch.notifications.is_empty() {
            tracing::info!(
                user_id = %recipient,
                original_count,
                "Skipping email digest publish — all queued notifications are now read, deleted, or missing"
            );
            return Ok(ClaimResult::Ready(()));
        }

        let email_notif = f(batch)?;

        let typename = NotificationTypeName::new_from_notif(&email_notif);

        // Check if the user has disabled this notification type
        let type_disabled_users = self
            .repository
            .get_users_with_type_disabled(typename.as_ref(), &[recipient.copied()])
            .await?;

        if type_disabled_users.contains(&recipient) {
            tracing::info!(
                user_id = %recipient,
                notification_type = %typename.as_ref(),
                "Skipping email digest publish — user has disabled this notification type"
            );
            return Ok(ClaimResult::Ready(()));
        }

        let email_content = EmailCreateBundle::new(&email_notif).with_recipient(recipient);

        let message: QueueMessage<'static, T> =
            QueueMessage::new_from_email(email_content, &typename);

        self.queue.publish(vec![message]).await?;

        Ok(ClaimResult::Ready(()))
    }
}
