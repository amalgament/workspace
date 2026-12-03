//! Whether a person's organization has bought credits, for the import
//! limits' free allowance (`import::domain::models::calls`), asked of the
//! platform through the authentication service; and the alerts the import
//! sweeper sends the operator when an internal limit trips.
//!
//! Every connected-app call an import makes asks, so answers are cached: a
//! purchase never goes away, so it is kept; any other answer is asked again
//! after [`RECHECK`], so a purchase lifts the allowance within a minute.

#[cfg(test)]
mod test;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;

use authentication_service_client::amalgament_credits::ImportLimitAlertOutcome;
use authentication_service_client::amalgament_credits::PlatformImportCheck;
use import::domain::models::calls::{AlertOutcome, LimitTrip, Purchase};
use import::domain::ports::{ImportPurchases, LimitAlerts};
use macro_user_id::user_id::MacroUserIdStr;

/// How long an answer other than a purchase is kept.
const RECHECK: Duration = Duration::from_secs(60);

/// The most people whose answers are kept; past it the cache starts over.
const KEPT: usize = 10_000;

/// The future the platform's answer comes back in.
pub type CheckFuture<'a> =
    Pin<Box<dyn Future<Output = Result<PlatformImportCheck, rootcause::Report>> + Send + 'a>>;

/// Asks the platform; the authentication service client in hosts.
pub trait ImportChecks: Send + Sync + 'static {
    /// The platform's answer for `user`.
    fn check<'a>(&'a self, user: &'a str) -> CheckFuture<'a>;
}

impl ImportChecks for authentication_service_client::AuthServiceClient {
    fn check<'a>(&'a self, user: &'a str) -> CheckFuture<'a> {
        Box::pin(async move {
            self.amalgament_import_check(user)
                .await
                .map_err(|error| rootcause::report!("{error}"))
        })
    }
}

/// [`ImportPurchases`] over the platform, cached.
pub struct PlatformImportPurchases<Checks> {
    checks: Option<Arc<Checks>>,
    answers: Mutex<HashMap<String, (Purchase, Instant)>>,
}

impl<Checks> PlatformImportPurchases<Checks> {
    /// Ask `checks`; with none (a host without the authentication service),
    /// everyone is outside the platform and no free allowance applies.
    pub fn new(checks: Option<Arc<Checks>>) -> Self {
        Self {
            checks,
            answers: Mutex::new(HashMap::new()),
        }
    }

    fn kept(&self, user: &str, now: Instant) -> Option<Purchase> {
        let answers = self.answers.lock().ok()?;
        let (purchase, at) = answers.get(user)?;
        (*purchase == Purchase::Purchased || now.duration_since(*at) < RECHECK).then_some(*purchase)
    }

    fn keep(&self, user: &str, purchase: Purchase, now: Instant) {
        if let Ok(mut answers) = self.answers.lock() {
            if answers.len() >= KEPT {
                answers.clear();
            }
            answers.insert(user.to_owned(), (purchase, now));
        }
    }
}

impl<Checks: ImportChecks> ImportPurchases for PlatformImportPurchases<Checks> {
    fn purchase<'a>(
        &'a self,
        user: &'a MacroUserIdStr<'static>,
    ) -> futures::future::BoxFuture<'a, Purchase> {
        Box::pin(async move {
            let Some(checks) = &self.checks else {
                return Purchase::NotLinked;
            };
            let now = Instant::now();
            if let Some(kept) = self.kept(user.as_ref(), now) {
                return kept;
            }
            let purchase = match checks.check(user.as_ref()).await {
                Ok(PlatformImportCheck::Purchased) => Purchase::Purchased,
                Ok(PlatformImportCheck::NotPurchased) => Purchase::NotPurchased,
                Ok(PlatformImportCheck::NotLinked) => Purchase::NotLinked,
                // Unknown: the ledger's memory of a past purchase decides, and
                // the answer is kept for a minute so an outage is not asked on
                // every call.
                Err(error) => {
                    tracing::warn!(error = ?error, "import purchase check unavailable");
                    Purchase::Unknown
                }
            };
            self.keep(user.as_ref(), purchase, now);
            purchase
        })
    }
}

/// [`LimitAlerts`] over the authentication service, which has the platform
/// email the operator.
pub struct PlatformLimitAlerts {
    client: Arc<authentication_service_client::AuthServiceClient>,
}

impl PlatformLimitAlerts {
    /// Send through `client`.
    pub fn new(client: Arc<authentication_service_client::AuthServiceClient>) -> Self {
        Self { client }
    }
}

impl LimitAlerts for PlatformLimitAlerts {
    fn alert<'a>(&'a self, trip: &'a LimitTrip) -> futures::future::BoxFuture<'a, AlertOutcome> {
        Box::pin(async move {
            let by = trip.by.as_ref();
            match self
                .client
                .amalgament_import_limit_tripped(
                    by.map(|by| by.user.as_str()),
                    trip.kind.as_ref(),
                    by.map(|by| by.source.as_ref()),
                    trip.calls,
                )
                .await
            {
                Ok(ImportLimitAlertOutcome::Emailed | ImportLimitAlertOutcome::NotEmailed) => {
                    AlertOutcome::Delivered
                }
                Ok(ImportLimitAlertOutcome::Rejected) => AlertOutcome::Rejected,
                Err(error) => {
                    tracing::warn!(error = ?error, "import limit alert did not reach the platform");
                    AlertOutcome::Retry
                }
            }
        })
    }
}
