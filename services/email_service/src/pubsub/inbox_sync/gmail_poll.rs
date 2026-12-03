//! A scheduled poll of a Gmail link that has no push watch (a Composio
//! link): one `history.list` from the stored history id, whose changes fan
//! out exactly as a Gmail notification's do. A poll that finds changes
//! rereads the label list first, as a notification does; a poll that finds
//! none makes no second provider call.
//!
//! The poll schedules its own next run and never asks the queue to retry:
//! a rate limit waits what Gmail asked for, other failures back off
//! (`composio_mail::poll::failure_delay`), and a lost grant pauses the link
//! until the user reconnects.
//!
//! The email domain's inbox sync knows nothing about Composio, so the
//! listener runs this operation itself (`process::process_message`) with the
//! adapters the domain service was composed with.

use crate::composio_mail::store;
use crate::pubsub::inbox_sync::error_handlers;
use crate::pubsub::inbox_sync::worker::InboxSyncContext;
use email::domain::mailbox::inbox_sync::InboxSyncFailureLog;
use email_api_client::domain::models::{EmailApiError, SyncCursor};
use models_email::gmail::inbox_sync::InboxSyncPubsubMessage;
use models_email::service::backfill::{
    BackfillJob, BackfillOperation, BackfillPubsubMessage, InitPayload, JobScopedPayload,
};
use models_email::service::link::{Link, UserProvider};
use models_email::service::pubsub::{
    DetailedError, FailureReason, LinkManagerMessage, ProcessingError,
};
use sqlx::PgPool;
use sqs_worker::cleanup_message;
use std::result;
use uuid::Uuid;

/// Run one `GmailPoll` delivery and acknowledge it as the domain would.
pub(crate) async fn process(
    ctx: &InboxSyncContext,
    message: &aws_sdk_sqs::types::Message,
    data: &InboxSyncPubsubMessage,
) -> anyhow::Result<()> {
    match run(ctx, data).await {
        Ok(()) => {
            cleanup_message(&ctx.sqs_worker, message).await?;
            Ok(())
        }
        Err(ProcessingError::NonRetryable(error)) => {
            error_handlers::handle_non_retryable_error(
                ctx,
                message,
                data,
                &error,
                InboxSyncFailureLog::Permanent,
            )
            .await
        }
        Err(ProcessingError::Retryable(error)) => {
            error_handlers::handle_retryable_error(data, &error).await
        }
    }
}

async fn run(
    ctx: &InboxSyncContext,
    data: &InboxSyncPubsubMessage,
) -> result::Result<(), ProcessingError> {
    let db = &ctx.service.effects.db;
    let link = email_db_client::links::get::fetch_link_by_id(db, data.link_id)
        .await
        .map_err(|e| db_error(e.context("Failed to fetch link from database")))?
        .ok_or_else(|| {
            ProcessingError::NonRetryable(DetailedError {
                reason: FailureReason::LinkNotFound,
                source: anyhow::anyhow!("No link found for id {}", data.link_id),
            })
        })?;
    // As for a Gmail notification: listing changes needs a live grant.
    if !link.is_sync_active || link.needs_reauth {
        tracing::debug!(
            link_id = %link.id,
            is_sync_active = link.is_sync_active,
            needs_reauth = link.needs_reauth,
            "Skipping inbox sync operation for link"
        );
        return Ok(());
    }
    gmail_poll(ctx, &link).await.map_err(|error| match error {
        ProcessingError::Retryable(DetailedError { reason, source }) => {
            ProcessingError::Retryable(DetailedError {
                reason,
                source: anyhow::anyhow!("gmail_poll: {}", source),
            })
        }
        ProcessingError::NonRetryable(DetailedError { reason, source }) => {
            ProcessingError::NonRetryable(DetailedError {
                reason,
                source: anyhow::anyhow!("gmail_poll: {}", source),
            })
        }
    })
}

#[tracing::instrument(skip(ctx, link), fields(link_id = %link.id))]
async fn gmail_poll(ctx: &InboxSyncContext, link: &Link) -> result::Result<(), ProcessingError> {
    let db = &ctx.service.effects.db;
    let email_api = &ctx.service.effects.email_api;
    let history_id = email_db_client::histories::fetch_history_id_for_link(
        db,
        link.email_address.0.as_ref(),
        UserProvider::Gmail,
    )
    .await
    .map_err(|e| db_error(e.context("Failed to fetch history id from db")))?
    .ok_or_else(|| {
        ProcessingError::NonRetryable(DetailedError {
            reason: FailureReason::DatabaseQueryFailed,
            source: anyhow::anyhow!("History id not found for link"),
        })
    })?;

    let batch = match email_api
        .list_changes(link.id, &SyncCursor::gmail(&history_id))
        .await
    {
        Ok(batch) => batch,
        Err(error) => return settle_failure(ctx, link, error).await,
    };
    // A label created since the last read is first seen on a changed message,
    // so the label list is reread only when the poll found changes.
    let changed = !batch.changes.message_ids_to_upsert.is_empty()
        || !batch.changes.labels_to_update.is_empty();
    if changed {
        let labels = match email_api.list_labels(link.id).await {
            Ok(labels) => labels,
            Err(error) => return settle_failure(ctx, link, error).await,
        };
        email::domain::mailbox::inbox_sync::sync_labels(&ctx.service.repository, link.id, &labels)
            .await
            .map_err(|e| db_error(e.context("Failed to reconcile labels")))?;
    }
    ctx.service
        .effects
        .gmail_history
        .accept(link.id, &history_id, batch)
        .await
        .map_err(|error| {
            db_error(
                anyhow::Error::new(error)
                    .context("Failed to atomically accept Gmail history and its work"),
            )
        })?;
    store::record_poll_success(db, link.id)
        .await
        .map_err(|e| db_error(anyhow::Error::new(e).context("Failed to reschedule the poll")))
}

async fn settle_failure(
    ctx: &InboxSyncContext,
    link: &Link,
    error: EmailApiError,
) -> result::Result<(), ProcessingError> {
    let db = &ctx.service.effects.db;
    match &error {
        EmailApiError::AuthRequired => {
            tracing::info!("Gmail poll needs the account reconnected; pausing");
            store::pause_for_reauth(db, link.id)
                .await
                .map_err(|e| db_error(e.into()))?;
            let newly_flagged = email_db_client::links::update::set_link_needs_reauth(db, link.id)
                .await
                .map_err(db_error)?;
            if newly_flagged {
                ctx.service
                    .queue
                    .0
                    .enqueue_link_manager_notification(LinkManagerMessage::NotifyReauthRequired {
                        link_id: link.id,
                    })
                    .await
                    .inspect_err(
                        |e| tracing::warn!(error = ?e, "failed to queue the reauth notice"),
                    )
                    .ok();
            }
            return Ok(());
        }
        EmailApiError::OutdatedCursor => {
            // A push link learns the current history id from its next
            // notification; a polled link reads it from the profile. The
            // recovery backfill covers the gap in between.
            match ctx.service.effects.email_api.current_cursor(link.id).await {
                Ok(cursor) => {
                    if let Ok(current) = cursor.as_str().parse::<u64>() {
                        schedule_stale_cursor_backfill(ctx, link, current).await?;
                        return store::record_poll_success(db, link.id)
                            .await
                            .map_err(|e| db_error(e.into()));
                    }
                }
                Err(error) => {
                    tracing::warn!(error = %error, "failed to read the current Gmail cursor");
                }
            }
        }
        _ => {}
    }
    let retry_after = match &error {
        EmailApiError::RateLimited { retry_after, .. } => *retry_after,
        _ => None,
    };
    tracing::warn!(error = %error, "Gmail poll failed; backing off");
    store::record_poll_failure(db, link.id, retry_after)
        .await
        .map_err(|e| db_error(e.into()))
}

/// Start (or reuse) a recovery backfill for the gap an expired cursor left,
/// then move the stored cursor to `current_history_id`.
async fn schedule_stale_cursor_backfill(
    ctx: &InboxSyncContext,
    link: &Link,
    current_history_id: u64,
) -> result::Result<(), ProcessingError> {
    let db = &ctx.service.effects.db;
    let (job, created) =
        ensure_recovery_backfill_job(db, link.id, link.fusionauth_user_id.as_str()).await?;

    let message = BackfillPubsubMessage {
        backfill_operation: BackfillOperation::Init(JobScopedPayload {
            link_id: link.id,
            job_id: job.id,
            payload: InitPayload {},
        }),
    };

    if let Err(enqueue_error) = ctx
        .service
        .queue
        .0
        .enqueue_email_backfill_message(message)
        .await
    {
        if created {
            email_db_client::backfill::job::update::fail_backfill_job(db, job.id)
                .await
                .map_err(recovery_db_error)?;
        }
        return Err(ProcessingError::Retryable(DetailedError {
            reason: FailureReason::SqsEnqueueFailed,
            source: enqueue_error.context("Failed to enqueue stale-cursor backfill"),
        }));
    }

    // A write failure is swallowed: the next poll meets the expired cursor
    // again, reuses the active job and retries the repair.
    let _ = email_db_client::histories::upsert_gmail_history(
        db,
        link.id,
        &current_history_id.to_string(),
    )
    .await
    .inspect_err(|error| {
        tracing::warn!(error = ?error, link_id = %link.id, "failed to repair stale gmail sync cursor");
    });

    Ok(())
}

/// Finds the link's active backfill job, creating one when none exists.
/// Returns the job and whether this call created it.
async fn ensure_recovery_backfill_job(
    db: &PgPool,
    link_id: Uuid,
    fusionauth_user_id: &str,
) -> result::Result<(BackfillJob, bool), ProcessingError> {
    let existing_job = email_db_client::backfill::job::get::get_active_backfill_job(db, link_id)
        .await
        .map_err(recovery_db_error)?;

    if let Some(job) = existing_job {
        return Ok((job, false));
    }

    match email_db_client::backfill::job::insert::create_backfill_job(
        db,
        link_id,
        fusionauth_user_id,
        None,
        // Stale-cursor recovery refreshes existing threads so the gap
        // window's replies are recovered.
        true,
    )
    .await
    .map_err(recovery_db_error)?
    {
        Some(job) => Ok((job, true)),
        None => {
            let job = email_db_client::backfill::job::get::get_active_backfill_job(db, link_id)
                .await
                .map_err(recovery_db_error)?
                .ok_or_else(|| {
                    recovery_db_error(anyhow::anyhow!(
                        "backfill insert conflicted but no active job was found"
                    ))
                })?;
            Ok((job, false))
        }
    }
}

fn recovery_db_error(error: impl Into<anyhow::Error>) -> ProcessingError {
    ProcessingError::Retryable(DetailedError {
        reason: FailureReason::DatabaseQueryFailed,
        source: error
            .into()
            .context("Failed to schedule stale-cursor backfill"),
    })
}

fn db_error(source: anyhow::Error) -> ProcessingError {
    ProcessingError::Retryable(DetailedError {
        reason: FailureReason::DatabaseQueryFailed,
        source,
    })
}
