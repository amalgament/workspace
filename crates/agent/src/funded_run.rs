//! Running one bounded piece of AI work against prepaid credits.
//!
//! In prepaid mode the metered transport refuses any provider call outside an
//! activated [`MeteringContext`]. A host that funds background work holds a
//! [`FundedRuns`] and runs each piece through [`run_funded`]: every provider
//! attempt inside reserves and arms its own bounded hold, and closing the run
//! afterwards lets settlement charge it exactly once from the journal.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use ai_usage::UsageContext;
use ai_usage::financial::{FinancialResult, RunId};

use crate::MeteringContext;

#[cfg(test)]
mod test;

/// The future [`FundedRuns::close`] returns.
pub type CloseFuture<'a> = Pin<Box<dyn Future<Output = FinancialResult<()>> + Send + 'a>>;

/// Where a host opens funded runs and marks them complete. Object-safe so
/// domain crates can take `Arc<dyn FundedRuns>` without depending on billing.
pub trait FundedRuns: Send + Sync {
    /// An activated scope for one run of `usage`'s work. Each provider attempt
    /// inside it is funded, or refused, separately.
    fn begin(&self, usage: UsageContext) -> MeteringContext;

    /// Mark `run_id` complete, so settlement charges its attempts. Idempotent.
    fn close(&self, run_id: RunId) -> CloseFuture<'_>;

    /// Record that `run_id` is still working, so recovery does not take it
    /// for abandoned while it waits on a person or a long tool.
    fn renew(&self, run_id: RunId) -> CloseFuture<'_>;

    /// Whether `run_id` has been closed, so no new attempt may join it.
    fn is_closed(&self, run_id: RunId) -> ClosedFuture<'_>;
}

/// The future [`FundedRuns::is_closed`] returns.
pub type ClosedFuture<'a> = Pin<Box<dyn Future<Output = FinancialResult<bool>> + Send + 'a>>;

/// How many closed runs of one job [`run_funded_job`] steps past before it
/// gives the job a fresh run.
const MAX_JOB_ATTEMPTS: u32 = 64;

/// Run a background job as a funded run keyed by the job's identity: `job`
/// and its `key` (a call id, a person and week).
///
/// The run is the job's first attempt whose run is not closed. A redelivery
/// of an attempt still open reuses its run, so nothing is charged twice; a
/// retry or a regeneration after that run closed, whether it succeeded or
/// failed, gets the next attempt and its own run.
pub async fn run_funded_job<F: Future>(
    funding: Option<&Arc<dyn FundedRuns>>,
    usage: UsageContext,
    job: &str,
    key: &[u8],
    work: F,
) -> F::Output {
    let Some(funding_ref) = funding else {
        return work.await;
    };
    let mut chosen = None;
    for attempt in 0..MAX_JOB_ATTEMPTS {
        let mut name = key.to_vec();
        name.extend_from_slice(&attempt.to_be_bytes());
        let candidate = usage.clone().with_job_run(job, &name);
        let Some(run_id) = candidate.request.and_then(|id| RunId::try_from(id).ok()) else {
            break;
        };
        match funding_ref.is_closed(run_id).await {
            Ok(false) => {
                chosen = Some(candidate);
                break;
            }
            Ok(true) => continue,
            Err(error) => {
                tracing::warn!(
                    ?error,
                    job,
                    "funded job run state unreadable; using a fresh run"
                );
                break;
            }
        }
    }
    // Past the attempts, or unreadable: a fresh run rather than no run.
    let usage = chosen.unwrap_or_else(|| usage.with_request(None));
    run_funded(funding, usage, work).await
}

/// How often a working run renews its lease. Recovery treats a run whose
/// lease is older than three of these as possibly abandoned.
pub const RUN_LEASE_RENEW_EVERY: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Run `work` as one funded run when `funding` is set. Without it the work
/// runs as before, which in prepaid mode means its provider calls are refused.
///
/// The run is closed when `work` finishes, and also if the future is dropped
/// part way (cancellation, timeout), so no run is left open.
pub async fn run_funded<F: Future>(
    funding: Option<&Arc<dyn FundedRuns>>,
    usage: UsageContext,
    work: F,
) -> F::Output {
    let Some(funding) = funding else {
        return work.await;
    };
    let scope = funding.begin(usage);
    let mut guard = CloseOnDrop {
        funding: Arc::clone(funding),
        run_id: scope.run_id(),
        closed: false,
    };
    let run_id = scope.run_id();
    // The lease is renewed now and while the work runs, and stops with it.
    let work = scope.scope(work);
    tokio::pin!(work);
    let mut ticks = tokio::time::interval(RUN_LEASE_RENEW_EVERY);
    let output = loop {
        tokio::select! {
            output = &mut work => break output,
            _ = ticks.tick() => {
                if let Err(error) = funding.renew(run_id).await {
                    tracing::warn!(?error, run_id = %run_id.as_uuid(), "funded AI run lease not renewed");
                }
            }
        }
    };
    guard.close().await;
    output
}

/// Closes its run on drop if it was not closed normally.
struct CloseOnDrop {
    funding: Arc<dyn FundedRuns>,
    run_id: RunId,
    closed: bool,
}

impl CloseOnDrop {
    async fn close(&mut self) {
        match self.funding.close(self.run_id).await {
            Ok(()) => self.closed = true,
            Err(error) => {
                tracing::error!(?error, run_id = %self.run_id.as_uuid(), "failed to close funded AI run");
            }
        }
    }
}

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        let funding = Arc::clone(&self.funding);
        let run_id = self.run_id;
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracing::error!(run_id = %run_id.as_uuid(), "funded AI run dropped outside a runtime; left for recovery");
            return;
        };
        runtime.spawn(async move {
            if let Err(error) = funding.close(run_id).await {
                tracing::error!(?error, run_id = %run_id.as_uuid(), "failed to close dropped funded AI run");
            }
        });
    }
}
