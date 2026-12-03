//! Sending internal import limits that tripped to us (an email to the
//! operator, through the platform). The sweeper calls [`send`] each pass.

use crate::domain::models::calls::AlertOutcome;
use crate::domain::ports::{ImportRepo, LimitAlerts};

/// The most trips one pass sends.
pub(crate) const BATCH: u32 = 20;

/// Send up to [`BATCH`] unsent trips, oldest first. A trip that reached the
/// platform, or that it refused as it stands, is marked done, so a trip that
/// can never be sent cannot hold up the ones behind it; one not reached waits
/// for the next pass.
pub(crate) async fn send<R: ImportRepo>(repo: &R, alerts: &dyn LimitAlerts) {
    let trips = match repo.unalerted_limit_trips(BATCH).await {
        Ok(trips) => trips,
        Err(error) => {
            tracing::warn!(error = ?error, "could not read tripped import limits");
            return;
        }
    };
    for trip in &trips {
        match alerts.alert(trip).await {
            AlertOutcome::Delivered => {}
            AlertOutcome::Rejected => tracing::error!(
                event = "import.limit_alert_rejected",
                limit = trip.kind.as_ref(),
                day = %trip.day,
                source = trip.by.as_ref().map(|by| by.source.as_ref()),
                "an import limit alert was refused and is not sent again"
            ),
            AlertOutcome::Retry => {
                tracing::warn!(
                    limit = trip.kind.as_ref(),
                    "an import limit alert did not reach the platform; it is sent again"
                );
                continue;
            }
        }
        if let Err(error) = repo.mark_limit_trip_alerted(trip).await {
            tracing::warn!(error = ?error, "could not mark an import limit alert sent");
        }
    }
}
