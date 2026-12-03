use super::email_api_error::map_email_api_error;
use super::*;
use crate::domain::mailbox::inbox_sync::sync_labels;
use models_email::service::{
    backfill::{self, InitPayload, JobScopedPayload},
    link,
    pubsub::{DetailedError, FailureReason, ProcessingError},
};
use std::cmp::min;
use uuid::Uuid;

/// This step is invoked via the API when a new job is created.
/// Populates total_threads value in backfill_job row, and sends the first ListThreads message.
#[tracing::instrument(skip(ctx))]
pub async fn init_backfill<R, G, Q, E, C>(
    ctx: &BackfillService<R, G, Q, E, C>,
    scope: &JobScopedPayload<InitPayload>,
    link: &link::Link,
    backfill_job: &backfill::BackfillJob,
) -> Result<(), ProcessingError>
where
    R: BackfillRepository,
    G: BackfillGmail,
    Q: BackfillQueue,
    E: BackfillEffects,
    C: BackfillCrm,
{
    let lease_token = match ctx
        .repository
        .claim_init_lease(scope.job_id)
        .await
        .map_err(database_error)?
    {
        InitLeaseClaim::Claimed(lease_token) => lease_token,
        InitLeaseClaim::Complete => return Ok(()),
        InitLeaseClaim::Busy => return Err(init_lease_busy()),
        InitLeaseClaim::NotFound => {
            return Err(ProcessingError::NonRetryable(DetailedError {
                reason: FailureReason::BackfillJobNotFound,
                source: anyhow::anyhow!("email backfill job was not found"),
            }));
        }
    };

    let initialization = initialize_backfill(ctx, scope, link, backfill_job, lease_token);
    tokio::pin!(initialization);
    let heartbeat = maintain_init_lease(ctx, scope.job_id, lease_token);
    tokio::pin!(heartbeat);
    let result = tokio::select! {
        biased;
        lease_result = &mut heartbeat => lease_result,
        initialization_result = &mut initialization => initialization_result,
    };
    if result.is_err() {
        ctx.repository
            .release_init_lease(scope.job_id, lease_token)
            .await
            .inspect_err(|error| {
                tracing::error!(
                    error = ?error,
                    job_id = %scope.job_id,
                    "failed to release email backfill init lease"
                );
            })
            .ok();
    }
    result
}

async fn initialize_backfill<R, G, Q, E, C>(
    ctx: &BackfillService<R, G, Q, E, C>,
    scope: &JobScopedPayload<InitPayload>,
    link: &link::Link,
    backfill_job: &backfill::BackfillJob,
    lease_token: Uuid,
) -> Result<(), ProcessingError>
where
    R: BackfillRepository,
    G: BackfillGmail,
    Q: BackfillQueue,
    E: BackfillEffects,
    C: BackfillCrm,
{
    tracing::info!("Initializing backfill job");

    // ensure we have the user's labels in the db
    let labels = ctx
        .gmail
        .labels(link.id)
        .await
        .map_err(|error| map_email_api_error(error, "Failed to list provider labels"))?;
    sync_labels(&ctx.repository, link.id, &labels)
        .await
        .map_err(|e| {
            ProcessingError::Retryable(DetailedError {
                reason: FailureReason::DatabaseQueryFailed,
                source: e.context("Failed to reconcile labels"),
            })
        })?;

    match ctx.effects.sync_contacts(link).await {
        Ok(()) => ctx.effects.colleague_dms(link).await,
        Err(e) => tracing::error!(error = ?e, "Failed to sync contacts"),
    }

    let threads_requested_limit = backfill_job.threads_requested_limit;

    // The number of threads the backfill covers: the whole mailbox, or for a
    // Composio link the threads inside its window, counted by listing them
    // with the same floor the ListThreads steps use.
    let total_threads = match super::listing::received_after(ctx, link, backfill_job).await? {
        Some(after) => count_threads_received_after(ctx, link, after).await?,
        None => ctx
            .gmail
            .thread_count(link.id)
            .await
            .map_err(|error| map_email_api_error(error, "Failed to get provider thread count"))?,
    };
    let total_threads = i32::try_from(total_threads).map_err(|error| {
        ProcessingError::NonRetryable(DetailedError {
            reason: FailureReason::InvalidData,
            source: anyhow::Error::new(error).context("Provider thread count exceeds i32"),
        })
    })?;

    // If thread count is not specified, populate all available threads. Otherwise,
    // populate up to the requested number or total available, whichever is smaller
    let total_threads = match threads_requested_limit {
        Some(requested) => min(total_threads, requested),
        None => total_threads,
    };

    ctx.repository
        .update_total_threads(scope.job_id, total_threads)
        .await
        .map_err(|e| {
            ProcessingError::Retryable(DetailedError {
                reason: FailureReason::DatabaseQueryFailed,
                source: e.context("Failed to update total_threads"),
            })
        })?;

    // With no threads to list, no per-thread message is ever enqueued, so the
    // per-thread completion path that finalizes the job never runs. Complete
    // the job directly instead. Completion atomically clears this init lease;
    // if it fails, the outer error path releases the lease so a retry can
    // finish both the email and associated calendar jobs.
    if total_threads == 0 {
        super::completion::handle_job_completed(ctx, scope.job_id, Some(lease_token)).await?;
        return Ok(());
    }

    ctx.effects
        .init_progress(scope.job_id, total_threads)
        .await
        .map_err(|e| {
            ProcessingError::Retryable(DetailedError {
                reason: FailureReason::RedisQueryFailed,
                source: e.context("Failed to create entry in redis for job"),
            })
        })?;

    if !ctx
        .repository
        .finalize_initialization(scope.job_id, lease_token)
        .await
        .map_err(database_error)?
    {
        return Err(init_lease_busy());
    }

    Ok(())
}

async fn maintain_init_lease<R, G, Q, E, C>(
    ctx: &BackfillService<R, G, Q, E, C>,
    job_id: Uuid,
    lease_token: Uuid,
) -> Result<(), ProcessingError>
where
    R: BackfillRepository,
    G: BackfillGmail,
    Q: BackfillQueue,
    E: BackfillEffects,
    C: BackfillCrm,
{
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        let renewal = ctx.repository.renew_init_lease(job_id, lease_token).await;
        match renewal {
            Ok(InitLeaseRenewal::Renewed) => {}
            Ok(InitLeaseRenewal::Complete) => return Ok(()),
            Ok(InitLeaseRenewal::Lost) => return Err(init_lease_busy()),
            Ok(InitLeaseRenewal::NotFound) => {
                return Err(ProcessingError::NonRetryable(DetailedError {
                    reason: FailureReason::BackfillJobNotFound,
                    source: anyhow::anyhow!("email backfill job was not found"),
                }));
            }
            Err(error) => {
                tracing::error!(
                    error = ?error,
                    job_id = %job_id,
                    "failed to extend email backfill init lease"
                );
                return Err(database_error(error));
            }
        }
    }
}

fn init_lease_busy() -> ProcessingError {
    ProcessingError::Retryable(DetailedError {
        reason: FailureReason::EmailBackfillInitBusy,
        source: anyhow::anyhow!("email backfill init is already leased"),
    })
}

fn database_error(error: anyhow::Error) -> ProcessingError {
    ProcessingError::Retryable(DetailedError {
        reason: FailureReason::DatabaseQueryFailed,
        source: error,
    })
}

/// Threads per page when counting a link's backfill window.
const COUNT_PAGE_SIZE: u32 = 500;
/// Pages a window count reads before giving up: 200,000 threads at 500 a page,
/// far past any real mailbox's 30 days. A listing that never ends is a
/// provider fault, and each page is a paid proxy call.
const MAX_COUNT_PAGES: u32 = 400;

/// Counts the link's threads with a message received after `after`, one
/// listing page at a time.
async fn count_threads_received_after<R, G, Q, E, C>(
    ctx: &BackfillService<R, G, Q, E, C>,
    link: &link::Link,
    after: chrono::DateTime<chrono::Utc>,
) -> Result<u64, ProcessingError>
where
    R: BackfillRepository,
    G: BackfillGmail,
    Q: BackfillQueue,
    E: BackfillEffects,
    C: BackfillCrm,
{
    let mut total: u64 = 0;
    let mut page_token: Option<String> = None;
    for _ in 0..MAX_COUNT_PAGES {
        let page = ctx
            .gmail
            .list_threads(
                link.id,
                COUNT_PAGE_SIZE,
                page_token.as_deref(),
                &[],
                Some(after),
            )
            .await
            .map_err(|error| map_email_api_error(error, "Failed to count provider threads"))?;
        total += page.threads.len() as u64;
        match page.next_page_token {
            Some(next) => page_token = Some(next),
            None => return Ok(total),
        }
    }
    tracing::warn!(
        link_id = %link.id,
        pages = MAX_COUNT_PAGES,
        threads = total,
        "the backfill window's thread listing did not end"
    );
    Err(ProcessingError::NonRetryable(DetailedError {
        reason: FailureReason::InvalidData,
        source: anyhow::anyhow!(
            "the thread listing did not end after {MAX_COUNT_PAGES} pages ({total} threads)"
        ),
    }))
}
