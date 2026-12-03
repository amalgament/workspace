//! Disconnecting connections made once to import (owner decision: once
//! everything is imported the connection ends, so it costs no more provider
//! calls). A connection goes only when no import from its app is planning,
//! staged, writing, proposed or copying; the latest one finished cleanly,
//! after the connection was made; and the grace period since has passed.
//! Anything else keeps it, so a failed or cancelled import can be retried.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};

use crate::domain::models::{AppImportActivity, ImportSource, OneTimeConnection};
use crate::domain::ports::{ImportRepo, OneTimeConnections, Result};

#[cfg(test)]
mod test;

/// How long a clean import's connection stays before it is disconnected,
/// unless the host sets another: time to look the import over and import
/// again without reconnecting.
pub const ONE_TIME_GRACE: Duration = Duration::hours(24);

/// Connections looked at per sweep, oldest change first.
const PER_SWEEP: u32 = 200;

/// The host's one-time connections and how long a clean import's
/// connection stays.
#[derive(Clone)]
pub(crate) struct OneTimeSweep {
    pub(crate) connections: Arc<dyn OneTimeConnections>,
    pub(crate) grace: Duration,
}

/// The workspace sources an app's connection backs (Slack never imports
/// through a workspace run).
fn sources_for(app_slug: &str) -> Vec<ImportSource> {
    ImportSource::all()
        .into_iter()
        .filter(|source| source.is_workspace() && source.pipedream_app_slugs().contains(&app_slug))
        .collect()
}

/// Whether `connection` may go now, given its app's imports.
fn finished_with(
    connection: &OneTimeConnection,
    activity: AppImportActivity,
    grace: Duration,
    now: DateTime<Utc>,
) -> bool {
    match activity {
        AppImportActivity::Clean { finished_at } => {
            finished_at >= connection.connected_at && now - finished_at >= grace
        }
        AppImportActivity::Busy | AppImportActivity::Unclean | AppImportActivity::Never => false,
    }
}

/// Disconnect the one-time connections whose imports finished cleanly at
/// least `grace` ago. Returns how many were disconnected.
#[tracing::instrument(skip_all, fields(listed = tracing::field::Empty, disconnected = tracing::field::Empty), err)]
pub(crate) async fn disconnect_finished<R: ImportRepo>(
    repo: &R,
    sweep: &OneTimeSweep,
    now: DateTime<Utc>,
) -> Result<u32> {
    // Grants whose deletion failed earlier come first: none may outlive its
    // row unnoticed.
    if let Err(error) = sweep.connections.retry_provider_deletes().await {
        tracing::warn!(error = ?error, "could not retry provider deletions");
    }
    let listed = sweep
        .connections
        .list(PER_SWEEP)
        .await
        .map_err(crate::domain::ports::ImportError::Other)?;
    tracing::Span::current().record("listed", listed.len());
    let mut disconnected = 0;
    for connection in &listed {
        let activity = repo
            .app_import_activity(
                &connection.user,
                &sources_for(&connection.app_slug),
                &connection.app_slug,
            )
            .await?;
        if !finished_with(connection, activity, sweep.grace, now) {
            continue;
        }
        match sweep.connections.disconnect(connection).await {
            Ok(true) => {
                disconnected += 1;
                tracing::info!(
                    user_id = %connection.user,
                    app = %connection.app_slug,
                    "disconnected a one-time import connection"
                );
            }
            Ok(false) => {}
            Err(error) => tracing::warn!(
                error = ?error,
                app = %connection.app_slug,
                "could not disconnect a one-time import connection"
            ),
        }
    }
    tracing::Span::current().record("disconnected", disconnected);
    Ok(disconnected)
}
