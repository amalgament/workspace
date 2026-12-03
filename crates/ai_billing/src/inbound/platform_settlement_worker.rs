//! Restartable handoff of closed, financially admitted runs to platform credits.

use std::collections::HashMap;
use std::time::Duration;

use ai_usage::domain::financial::{FinancialError, RunId};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::outbound::PgPlatformFunding;

#[cfg(test)]
mod test;

const PASS_LIMIT: usize = 100;
const PAGE_LIMIT: u16 = 25;
const RUN_TIMEOUT: Duration = Duration::from_secs(30);
/// Consecutive unavailable runs that mean the bridge itself is down.
const OUTAGE_STREAK: u32 = 3;
const FIRST_RETRY: Duration = Duration::from_secs(60);
const LAST_RETRY: Duration = Duration::from_secs(60 * 60);

/// Pause between bounded passes. A failed platform hop waits for the next pass.
pub const PLATFORM_SETTLEMENT_INTERVAL: Duration = Duration::from_secs(60);

/// Runs whose settlement the platform could not take (a held message answers
/// 423 through the authentication service) wait with exponential backoff, so
/// one held message never blocks the runs after it. Only a streak of failures
/// in a row reads as an outage and ends the pass.
#[derive(Default)]
struct RetryAfter {
    runs: HashMap<RunId, (Instant, u32)>,
    streak: u32,
}

impl RetryAfter {
    fn ready(&self, run_id: RunId, now: Instant) -> bool {
        self.runs.get(&run_id).is_none_or(|(at, _)| *at <= now)
    }

    fn settled(&mut self, run_id: RunId) {
        self.runs.remove(&run_id);
        self.streak = 0;
    }

    /// Defer one unavailable run; true when the streak says the bridge is down.
    fn unavailable(&mut self, run_id: RunId, now: Instant) -> bool {
        let failures = self.runs.get(&run_id).map_or(0, |(_, failures)| *failures) + 1;
        let delay = FIRST_RETRY
            .saturating_mul(2_u32.saturating_pow(failures - 1))
            .min(LAST_RETRY);
        self.runs.insert(run_id, (now + delay, failures));
        self.streak += 1;
        self.streak >= OUTAGE_STREAK
    }

    /// Start a pass; forget runs another replica has long since settled.
    fn pass_ended(&mut self, now: Instant) {
        self.streak = 0;
        self.runs.retain(|_, (at, _)| *at + LAST_RETRY > now);
    }
}

/// Retry durable completions until shutdown. Replicas serialize each run in Postgres.
pub async fn run_platform_settlement_worker(
    funding: PgPlatformFunding,
    shutdown: CancellationToken,
) {
    let mut interval = tokio::time::interval(PLATFORM_SETTLEMENT_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut after: Option<RunId> = None;
    let mut retry = RetryAfter::default();
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = interval.tick() => {}
        }
        retry.pass_ended(Instant::now());
        match funding.pending_orphaned_runs(PAGE_LIMIT).await {
            Ok(runs) => {
                for run_id in runs {
                    if shutdown.is_cancelled() {
                        return;
                    }
                    if let Err(error) = funding.close_run(run_id).await {
                        tracing::warn!(?error, run_id = %run_id.as_uuid(), "orphaned platform AI run closure failed");
                    }
                }
            }
            Err(error) => tracing::warn!(?error, "orphaned platform AI run scan failed"),
        }
        let mut visited = 0;
        while visited < PASS_LIMIT {
            let page = match funding.pending_closed_runs(after, PAGE_LIMIT).await {
                Ok(page) => page,
                Err(error) => {
                    tracing::warn!(?error, "platform AI settlement scan failed");
                    after = None;
                    break;
                }
            };
            if page.is_empty() {
                after = None;
                break;
            }
            let mut outage = false;
            for run_id in page {
                if shutdown.is_cancelled() {
                    return;
                }
                after = Some(run_id);
                visited += 1;
                if retry.ready(run_id, Instant::now()) {
                    match tokio::time::timeout(RUN_TIMEOUT, funding.settle_closed_run(run_id)).await
                    {
                        Ok(Ok(Some(charged_minor))) => {
                            retry.settled(run_id);
                            tracing::info!(
                                run_id = %run_id.as_uuid(), charged_minor, "platform AI run settled"
                            );
                        }
                        Ok(Ok(None)) => retry.settled(run_id),
                        Ok(Err(FinancialError::Infrastructure(error))) => {
                            tracing::warn!(?error, run_id = %run_id.as_uuid(), "platform AI settlement unavailable or held; retrying later");
                            outage = retry.unavailable(run_id, Instant::now());
                        }
                        Ok(Err(error)) => {
                            tracing::error!(?error, run_id = %run_id.as_uuid(), "platform AI run needs reconciliation")
                        }
                        Err(_) => {
                            tracing::warn!(run_id = %run_id.as_uuid(), "platform AI settlement timed out");
                            outage = retry.unavailable(run_id, Instant::now());
                        }
                    }
                }
                if outage {
                    tracing::warn!("platform AI settlement paused after repeated failures");
                    after = None;
                    break;
                }
                if visited == PASS_LIMIT {
                    break;
                }
            }
            if after.is_none() {
                break;
            }
        }
    }
}
