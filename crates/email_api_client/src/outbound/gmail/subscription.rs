//! Gmail mailbox-subscription capability implementation.

use chrono::{TimeZone, Utc};

use crate::domain::models::{AccessToken, EmailApiError, ProviderSubscription, SyncCursor};
use crate::domain::ports::{MailboxSubscriptionClient, MailboxSyncClient};

use super::{GmailApiClientRepository, is_watch_conflict, map_gmail_error, map_watch_error};

impl MailboxSubscriptionClient for GmailApiClientRepository {
    async fn subscribe(
        &self,
        access_token: &AccessToken,
    ) -> Result<ProviderSubscription, EmailApiError> {
        if access_token.is_composio() {
            return self.composio_subscription(access_token).await;
        }
        let token = access_token;
        let watch = match self.client.register_watch(token).await {
            Ok(watch) => watch,
            Err(error) if is_watch_conflict(&error) => {
                tracing::warn!(
                    error = %error,
                    "Gmail watch conflict; stopping the existing watch and retrying once"
                );
                self.client
                    .stop_watch(token)
                    .await
                    .map_err(map_gmail_error)?;
                self.client
                    .register_watch(token)
                    .await
                    .map_err(map_watch_error)?
            }
            Err(error) => return Err(map_watch_error(error)),
        };

        let expiration =
            watch
                .expiration
                .parse::<i64>()
                .map_err(|error| EmailApiError::Permanent {
                    message: format!("Gmail watch returned an invalid expiration: {error}"),
                })?;
        let expires_at = Utc
            .timestamp_millis_opt(expiration)
            .single()
            .ok_or_else(|| EmailApiError::Permanent {
                message: "Gmail watch returned an out-of-range expiration".to_string(),
            })?;

        Ok(ProviderSubscription::new(
            SyncCursor::gmail(watch.history_id),
            expires_at,
        ))
    }

    async fn unsubscribe(&self, access_token: &AccessToken) -> Result<(), EmailApiError> {
        // A Composio connection never registered a watch.
        if access_token.is_composio() {
            return Ok(());
        }
        self.client
            .stop_watch(access_token)
            .await
            .map_err(map_gmail_error)
    }
}

/// How long a Composio connection's stand-in subscription lasts: Gmail's own
/// watch lifetime, so renewal runs on the schedule it already has.
const COMPOSIO_SUBSCRIPTION_LIFETIME: chrono::Duration = chrono::Duration::days(7);

impl GmailApiClientRepository {
    /// Composio connections have no push watch: they are polled. Subscribing
    /// only records the mailbox's current sync cursor
    /// ([`MailboxSyncClient::current_cursor`], one profile read).
    async fn composio_subscription(
        &self,
        access_token: &AccessToken,
    ) -> Result<ProviderSubscription, EmailApiError> {
        let cursor = self.current_cursor(access_token).await?;
        Ok(ProviderSubscription::new(
            cursor,
            Utc::now() + COMPOSIO_SUBSCRIPTION_LIFETIME,
        ))
    }
}
