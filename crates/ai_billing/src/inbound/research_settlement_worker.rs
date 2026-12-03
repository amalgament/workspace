//! Settles research runs a host left open: a process that died mid-run
//! leaves its run unsettled and its holds armed. A run open longer than any
//! research request lasts is settled at what it spent (`PgResearchFunding`).

use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::domain::research::ResearchFunding;
use crate::outbound::pg_research_funding::PgResearchFunding;

/// How often the worker looks.
pub const RESEARCH_SETTLEMENT_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// A run open this long has no live host: research requests finish in
/// minutes, so recovery never settles a run still filling.
const STALE_AFTER: chrono::TimeDelta = chrono::TimeDelta::hours(1);

/// Runs settled in one pass at most.
const PASS_LIMIT: u16 = 50;

/// Settle stale research runs until shutdown. Settlement locks each team and
/// replays, so every replica may run it.
pub async fn run_research_settlement_worker(funding: PgResearchFunding, shutdown: CancellationToken) {
    let mut interval = tokio::time::interval(RESEARCH_SETTLEMENT_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = interval.tick() => {}
        }
        let runs = match funding
            .unsettled_runs(chrono::Utc::now() - STALE_AFTER, PASS_LIMIT)
            .await
        {
            Ok(runs) => runs,
            Err(error) => {
                tracing::warn!(?error, "stale research run scan failed");
                continue;
            }
        };
        for run_id in runs {
            if shutdown.is_cancelled() {
                return;
            }
            match funding.settle(run_id).await {
                Ok(charged_minor) => {
                    tracing::info!(%run_id, charged_minor, "stale research run settled");
                }
                Err(error) => {
                    tracing::warn!(?error, %run_id, "stale research run not settled; retrying next pass");
                }
            }
        }
    }
}
