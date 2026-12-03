//! The Gmail poll for Composio links. Gmail has no push for these links, so
//! a loop claims links whose `next_poll_at` has passed and queues one
//! `GmailPoll` inbox-sync operation each; the operation reads one
//! `history.list` page set from the stored history id and reschedules the
//! link (`store::record_poll_success` / `record_poll_failure`).

use super::{MAX_BACKOFF_SECS, store};
use models_email::gmail::inbox_sync::{InboxSyncOperation, InboxSyncPubsubMessage};
use sqlx::PgPool;
use std::time::Duration;

/// How many due links one claim takes.
const CLAIM_BATCH: i64 = 50;

/// How long a claimed poll waits before it is claimed again, should its queue
/// message be lost. Longer than the inbox-sync queue's retries.
const POLL_LEASE: Duration = Duration::from_secs(15 * 60);

/// Seconds until the next poll after `failures` consecutive failures: what a
/// rate limit asked for, otherwise the interval doubled per failure, never
/// more than [`MAX_BACKOFF_SECS`].
pub fn failure_delay(interval_secs: i64, failures: i32, retry_after: Option<Duration>) -> i64 {
    if let Some(retry_after) = retry_after {
        let secs = i64::try_from(retry_after.as_secs()).unwrap_or(MAX_BACKOFF_SECS);
        return secs.clamp(1, MAX_BACKOFF_SECS);
    }
    let doublings = u32::try_from(failures.clamp(0, 20)).unwrap_or(20);
    interval_secs
        .max(1)
        .saturating_mul(1_i64 << doublings)
        .min(MAX_BACKOFF_SECS)
}

/// Queue a `GmailPoll` for every due link. Returns how many were queued. A
/// link whose message fails to send is made due again for the next pass.
pub async fn enqueue_due_polls(db: &PgPool, queue: &sqs_client::SQS) -> anyhow::Result<usize> {
    let links = store::claim_due_gmail_polls(db, CLAIM_BATCH, POLL_LEASE).await?;
    let mut queued = 0;
    for link_id in links {
        let message = InboxSyncPubsubMessage {
            link_id,
            operation: InboxSyncOperation::GmailPoll,
        };
        match queue.enqueue_gmail_inbox_sync_notification(message).await {
            Ok(_) => queued += 1,
            Err(error) => {
                tracing::warn!(error = ?error, %link_id, "failed to queue a Gmail poll");
                store::release_gmail_poll(db, link_id)
                    .await
                    .inspect_err(|error| {
                        tracing::warn!(error = ?error, %link_id, "failed to release a Gmail poll; it is retried after its lease");
                    })
                    .ok();
            }
        }
    }
    Ok(queued)
}
