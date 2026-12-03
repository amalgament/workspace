//! App query runs counted in the shared Redis rate limit, per viewer per app.

use std::time::Duration;

use macro_user_id::user_id::MacroUserIdStr;
use rate_limit::{RateLimitConfig, RateLimitKey, RateLimitService};
use uuid::Uuid;

use crate::domain::ports::QueryRateLimit;

/// Most query runs one viewer makes from one app per window.
pub const RUNS_PER_WINDOW: u64 = 120;
/// The window.
pub const WINDOW: Duration = Duration::from_secs(60);

/// [`QueryRateLimit`] over the repository's rate limit service.
#[derive(Debug, Clone)]
pub struct SharedQueryRateLimit<Limiter>(pub Limiter);

impl<Limiter: RateLimitService> QueryRateLimit for SharedQueryRateLimit<Limiter> {
    async fn admit(
        &self,
        viewer: &MacroUserIdStr<'_>,
        app: Uuid,
    ) -> Result<bool, rootcause::Report> {
        let key = RateLimitKey::builder(&"app-query-run")
            .append(&viewer.as_ref())
            .append(&app)
            .finish();
        Ok(self
            .0
            .check_rate_limit(key, RateLimitConfig::new(RUNS_PER_WINDOW, WINDOW))
            .await?
            .is_ok())
    }
}
