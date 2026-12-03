use std::sync::Mutex;

use ai_usage::AiFeature;
use ai_usage::financial::{FinancialCapability, FinancialMode};
use tokio::sync::Notify;

use super::*;

/// Records what was opened and closed.
#[derive(Default)]
struct Runs {
    begun: Mutex<Vec<UsageContext>>,
    closed: Mutex<Vec<RunId>>,
    closed_signal: Notify,
    renewed: Mutex<Vec<RunId>>,
    /// Runs whose closure was recorded; empty when closure is "lost", as when
    /// a process dies before closing.
    closed_runs: Mutex<std::collections::HashSet<RunId>>,
    lose_closure: bool,
}

impl FundedRuns for Runs {
    fn begin(&self, usage: UsageContext) -> MeteringContext {
        self.begun.lock().unwrap().push(usage.clone());
        MeteringContext::new(
            FinancialMode::Activated,
            FinancialCapability::Unavailable,
            usage,
            vec![],
        )
    }

    fn close(&self, run_id: RunId) -> CloseFuture<'_> {
        Box::pin(async move {
            self.closed.lock().unwrap().push(run_id);
            if !self.lose_closure {
                self.closed_runs.lock().unwrap().insert(run_id);
            }
            self.closed_signal.notify_one();
            Ok(())
        })
    }

    fn renew(&self, run_id: RunId) -> CloseFuture<'_> {
        Box::pin(async move {
            self.renewed.lock().unwrap().push(run_id);
            Ok(())
        })
    }

    fn is_closed(&self, run_id: RunId) -> ClosedFuture<'_> {
        Box::pin(async move { Ok(self.closed_runs.lock().unwrap().contains(&run_id)) })
    }
}

fn usage() -> UsageContext {
    UsageContext::new(
        AiFeature::CallSummary,
        "macro|owner@example.com".to_owned().try_into().unwrap(),
    )
}

/// The work runs inside the run's scope, and the run is closed once, after it.
#[tokio::test]
async fn a_funded_run_is_scoped_and_closed_once() {
    let runs = Arc::new(Runs::default());
    let funding: Arc<dyn FundedRuns> = runs.clone();
    let seen = run_funded(Some(&funding), usage(), async {
        MeteringContext::current().map(|context| context.run_id())
    })
    .await;
    let begun = runs.begun.lock().unwrap().clone();
    assert_eq!(begun.len(), 1);
    assert_eq!(begun[0].feature, AiFeature::CallSummary);
    let closed = runs.closed.lock().unwrap().clone();
    assert_eq!(closed.len(), 1);
    assert_eq!(seen, Some(closed[0]), "work ran outside the run's scope");
}

/// Work dropped part way (a timeout or cancellation) still closes its run,
/// exactly once.
#[tokio::test]
async fn a_dropped_run_is_closed_once() {
    let runs = Arc::new(Runs::default());
    let funding: Arc<dyn FundedRuns> = runs.clone();
    let started = Arc::new(Notify::new());
    let task = tokio::spawn({
        let started = started.clone();
        async move {
            run_funded(Some(&funding), usage(), async move {
                started.notify_one();
                std::future::pending::<()>().await;
            })
            .await;
        }
    });
    started.notified().await;
    task.abort();
    let _ = task.await;
    runs.closed_signal.notified().await;
    assert_eq!(runs.closed.lock().unwrap().len(), 1);
    assert_eq!(runs.begun.lock().unwrap().len(), 1);
}

/// Without funding the work runs unscoped, so in prepaid mode the metered
/// transport refuses its provider calls.
#[tokio::test]
async fn unfunded_work_runs_unscoped() {
    let seen = run_funded(None, usage(), async {
        MeteringContext::current().is_some()
    })
    .await;
    assert!(!seen);
}

/// A working run renews its lease at once and every renewal period while it
/// runs, so recovery does not take a long run for abandoned; it stops
/// renewing when the work ends.
#[tokio::test(start_paused = true)]
async fn a_working_run_renews_its_lease() {
    let runs = Arc::new(Runs::default());
    let funding: Arc<dyn FundedRuns> = runs.clone();
    run_funded(Some(&funding), usage(), async {
        tokio::time::sleep(RUN_LEASE_RENEW_EVERY * 2 + std::time::Duration::from_secs(1)).await;
    })
    .await;
    let renewed = runs.renewed.lock().unwrap().len();
    assert_eq!(renewed, 3, "renewed at start and after each period");
    tokio::time::sleep(RUN_LEASE_RENEW_EVERY * 3).await;
    assert_eq!(runs.renewed.lock().unwrap().len(), renewed);
}

fn job_run(runs: &Runs, index: usize) -> RunId {
    let usage = runs.begun.lock().unwrap()[index].clone();
    RunId::try_from(usage.request.unwrap()).unwrap()
}

/// A retry or regeneration of a job whose run already closed gets the next
/// attempt and its own run, so it is never refused for reusing a closed run.
#[tokio::test]
async fn a_job_after_a_closed_run_gets_a_new_run() {
    let runs = Arc::new(Runs::default());
    let funding: Arc<dyn FundedRuns> = runs.clone();
    run_funded_job(Some(&funding), usage(), "call-summary", b"call-1", async {}).await;
    run_funded_job(Some(&funding), usage(), "call-summary", b"call-1", async {}).await;
    assert_ne!(job_run(&runs, 0), job_run(&runs, 1));
    // A different job keeps its own attempts.
    run_funded_job(Some(&funding), usage(), "call-name", b"call-1", async {}).await;
    assert_ne!(job_run(&runs, 2), job_run(&runs, 0));
}

/// A redelivery of an attempt whose run never closed (the process died)
/// reuses that run, so its holds are settled once, not charged twice.
#[tokio::test]
async fn a_redelivered_job_reuses_its_open_run() {
    let runs = Arc::new(Runs {
        lose_closure: true,
        ..Runs::default()
    });
    let funding: Arc<dyn FundedRuns> = runs.clone();
    run_funded_job(Some(&funding), usage(), "call-summary", b"call-1", async {}).await;
    run_funded_job(Some(&funding), usage(), "call-summary", b"call-1", async {}).await;
    assert_eq!(job_run(&runs, 0), job_run(&runs, 1));
}
