//! Ending a connection made once to import: its row goes first (only while
//! unchanged since it was listed), then its provider account. The provider
//! deletion is retried every sweep until the provider confirms it, so a
//! grant never outlives its row unnoticed; one that keeps failing is
//! reported once, at error level.

use crate::domain::models::{OneTimeConnection, PendingProviderDelete};
use crate::domain::ports::{ConnectionIntents, PipedreamConnect};

#[cfg(test)]
mod test;

/// Failed provider deletions after which we are told, once.
pub const ALERT_AFTER_ATTEMPTS: u16 = 5;

/// Pending provider deletions retried per sweep.
const RETRIES_PER_SWEEP: u32 = 100;

/// Disconnect `connection`: its row (only while unchanged since listed),
/// then its provider account. Returns whether the row went; a provider
/// failure leaves the account queued for the next sweep.
#[tracing::instrument(skip_all, fields(app = %connection.app_slug), err)]
pub async fn disconnect_one_time<S, P>(
    store: &S,
    provider: &P,
    connection: &OneTimeConnection,
) -> anyhow::Result<bool>
where
    S: ConnectionIntents,
    P: PipedreamConnect,
{
    if !store.delete_one_time(connection).await? {
        return Ok(false);
    }
    let pending = PendingProviderDelete {
        user_id: connection.user_id.clone(),
        app_slug: connection.app_slug.clone(),
        account_id: connection.account_id.clone(),
        attempts: 0,
    };
    delete_provider_account(store, provider, &pending).await?;
    Ok(true)
}

/// Retry every provider deletion not yet confirmed. Returns how many the
/// provider confirmed this time.
#[tracing::instrument(skip_all, fields(pending = tracing::field::Empty, deleted = tracing::field::Empty), err)]
pub async fn retry_provider_deletes<S, P>(store: &S, provider: &P) -> anyhow::Result<u32>
where
    S: ConnectionIntents,
    P: PipedreamConnect,
{
    let pending = store.pending_provider_deletes(RETRIES_PER_SWEEP).await?;
    tracing::Span::current().record("pending", pending.len());
    let mut deleted = 0;
    for account in &pending {
        if delete_provider_account(store, provider, account).await? {
            deleted += 1;
        }
    }
    tracing::Span::current().record("deleted", deleted);
    Ok(deleted)
}

/// One provider deletion attempt, recorded; reports once when it has failed
/// `ALERT_AFTER_ATTEMPTS` times. Returns whether the provider confirmed.
async fn delete_provider_account<S, P>(
    store: &S,
    provider: &P,
    pending: &PendingProviderDelete,
) -> anyhow::Result<bool>
where
    S: ConnectionIntents,
    P: PipedreamConnect,
{
    let outcome = provider.delete_account(&pending.account_id).await;
    let deleted = outcome.is_ok();
    let attempts = store.record_provider_delete(pending, deleted).await?;
    if let Err(error) = outcome {
        tracing::warn!(error = ?error, app = %pending.app_slug, attempts, "could not delete a one-time connection's provider account");
        if attempts >= ALERT_AFTER_ATTEMPTS && store.mark_provider_delete_alerted(pending).await? {
            tracing::error!(
                user_id = %pending.user_id,
                app = %pending.app_slug,
                attempts,
                "one_time.provider_delete_stuck: a disconnected one-time connection's provider grant could not be deleted"
            );
        }
    }
    Ok(deleted)
}
