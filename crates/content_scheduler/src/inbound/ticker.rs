//! The loop that runs the scheduler's rounds: one every [`EVERY`], one span
//! per round, stopped by its cancellation token. A post goes out within one
//! interval of its time.

#[cfg(test)]
mod test;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::domain::ports::{MediaLibrary, PostApprovals, PostRepo, SocialActions};
use crate::domain::scheduler::{PostScheduler, RoundReport};

/// How often a round runs.
pub const EVERY: Duration = Duration::from_secs(15);

/// One round of sending. Implemented by [`PostScheduler`].
pub trait Rounds: Send + Sync + 'static {
    /// Run one round at `now`.
    fn round(&self, now: DateTime<Utc>) -> impl Future<Output = RoundReport> + Send;
}

impl<Repo, Approvals, Actions, Media> Rounds for PostScheduler<Repo, Approvals, Actions, Media>
where
    Repo: PostRepo,
    Approvals: PostApprovals,
    Actions: SocialActions,
    Media: MediaLibrary,
{
    fn round(&self, now: DateTime<Utc>) -> impl Future<Output = RoundReport> + Send {
        PostScheduler::round(self, now)
    }
}

/// Spawn the loop on `tracker`: a round every `every`, the first at once,
/// at the time `clock` gives. `reports` (tests) hears each round's report.
pub fn spawn<R, Clock>(
    rounds: Arc<R>,
    every: Duration,
    clock: Clock,
    cancel: CancellationToken,
    tracker: &TaskTracker,
    reports: Option<mpsc::UnboundedSender<RoundReport>>,
) where
    R: Rounds,
    Clock: Fn() -> DateTime<Utc> + Send + Sync + 'static,
{
    tracker.spawn(async move {
        let mut interval = tokio::time::interval(every);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                _ = interval.tick() => {}
            }
            let report = rounds.round(clock()).await;
            if let Some(reports) = &reports {
                let _ = reports.send(report);
            }
        }
    });
}
