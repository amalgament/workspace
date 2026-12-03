//! The background check that takes a hostname live once its DNS is ready,
//! so a business that adds the record never has to come back and press
//! "check again". One span per round.

use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::domain::ports::DomainService;

/// Time between rounds.
pub const ROUND: Duration = Duration::from_secs(120);

/// Check pending hostnames every [`ROUND`] until cancelled.
pub async fn run_refresh<Service: DomainService>(service: Arc<Service>, cancel: CancellationToken) {
    let mut ticker = tokio::time::interval(ROUND);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = cancel.cancelled() => return,
            _ = ticker.tick() => {}
        }
        round(service.as_ref()).await;
    }
}

#[tracing::instrument(name = "customer_domains.refresh_round", skip_all)]
async fn round<Service: DomainService>(service: &Service) {
    match service.refresh_pending().await {
        Ok(live) if live > 0 => tracing::info!(live, "hostnames went live"),
        Ok(_) => {}
        Err(error) => tracing::warn!(error = ?error, "pending hostname round failed"),
    }
}
