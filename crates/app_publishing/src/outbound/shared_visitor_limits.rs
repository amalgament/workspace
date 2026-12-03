//! Visitor calls counted in the shared Redis rate limit.

use std::time::Duration;

use rate_limit::{RateLimitConfig, RateLimitKey, RateLimitService};

use crate::domain::models::Limit;
use crate::domain::ports::VisitorLimits;

/// [`VisitorLimits`] over the repository's rate limit service.
#[derive(Debug, Clone)]
pub struct SharedVisitorLimits<Limiter>(pub Limiter);

impl<Limiter: RateLimitService> VisitorLimits for SharedVisitorLimits<Limiter> {
    async fn admit(&self, limit: Limit, key: &str) -> Result<bool, rootcause::Report> {
        let (calls, seconds) = limit.allowance();
        let key = RateLimitKey::builder(&limit.name()).append(&key).finish();
        Ok(self
            .0
            .check_rate_limit(
                key,
                RateLimitConfig::new(calls, Duration::from_secs(seconds)),
            )
            .await?
            .is_ok())
    }
}
