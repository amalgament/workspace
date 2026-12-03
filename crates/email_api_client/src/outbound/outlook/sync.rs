use chrono::{DateTime, Utc};
use reqwest::Method;
use serde_json::json;

use super::{
    OutlookApiClientRepository,
    transport::{invalid_response, read_json},
    wire,
};
use crate::domain::models::{
    AccessToken, EmailApiError, MailboxChangePage, MailboxSubscription, ProviderId, StreamPosition,
    StreamToken,
};
use crate::domain::ports::{FolderChangeReader, MailboxWatchClient};

#[cfg(test)]
mod test;

impl FolderChangeReader for OutlookApiClientRepository {
    // 1: a round is not capped at 100 items by `$top`. Rounds started before
    // it hold at most the folder's newest 100 messages.
    const READER_REVISION: i16 = 1;

    async fn folder_changes(
        &self,
        token: &AccessToken,
        folder: &ProviderId,
        position: Option<&StreamToken>,
    ) -> Result<MailboxChangePage, EmailApiError> {
        let url = match position {
            Some(position) => self.continuation(position)?,
            None => {
                let mut url =
                    self.endpoint(&["me", "mailFolders", folder.as_str(), "messages", "delta"])?;
                url.query_pairs_mut().append_pair("$select", "id");
                // A Composio link's first walk covers its recent mail only.
                // Graph message delta accepts this one `$filter` form; the
                // continuation and delta links it returns keep the filter.
                if token.is_composio() {
                    let floor = Utc::now()
                        - chrono::Duration::days(
                            crate::domain::models::COMPOSIO_BACKFILL_WINDOW_DAYS,
                        );
                    url.query_pairs_mut().append_pair(
                        "$filter",
                        &format!(
                            "receivedDateTime ge {}",
                            floor.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
                        ),
                    );
                }
                url
            }
        };
        let page: wire::Page<wire::Change> = self.get_delta_page(token, url).await?;
        let mut changed = Vec::new();
        let mut removed = Vec::new();
        for message in page.value {
            let id = ProviderId::new(message.id)?;
            if message.removed.is_some() {
                removed.push(id);
            } else {
                changed.push(id);
            }
        }
        let position = match (page.next, page.delta) {
            (Some(next), None) => StreamPosition::Continue(StreamToken::new(next)),
            (None, Some(delta)) => StreamPosition::Checkpoint(StreamToken::new(delta)),
            _ => {
                return Err(invalid_response(
                    "delta page lacks one of nextLink and deltaLink",
                ));
            }
        };
        // Reject unsafe URLs before they can become durable checkpoints.
        let next = match &position {
            StreamPosition::Continue(t) | StreamPosition::Checkpoint(t) => t,
        };
        self.continuation(next)?;
        Ok(MailboxChangePage {
            changed,
            removed,
            position,
            reader_revision: Self::READER_REVISION,
        })
    }
}

impl MailboxWatchClient for OutlookApiClientRepository {
    async fn watches(
        &self,
        token: &AccessToken,
    ) -> Result<Vec<crate::domain::models::MailboxWatchDetails>, EmailApiError> {
        // Composio links are polled and never hold a Graph subscription.
        if token.is_composio() {
            return Ok(Vec::new());
        }
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Watch {
            id: String,
            expiration_date_time: DateTime<Utc>,
            notification_url: String,
            lifecycle_notification_url: Option<String>,
            resource: String,
        }
        let mut result = Vec::new();
        let mut visited = std::collections::HashSet::new();
        let mut url = self.endpoint(&["subscriptions"])?;
        loop {
            if !visited.insert(url.as_str().to_owned()) {
                return Err(invalid_response("subscriptions pages repeat"));
            }
            let page: wire::Page<Watch> = self.get(token, url).await?;
            for value in page.value {
                result.push(crate::domain::models::MailboxWatchDetails {
                    subscription: MailboxSubscription {
                        id: ProviderId::new(value.id)?,
                        expires_at: value.expiration_date_time,
                    },
                    notification_url: value.notification_url,
                    lifecycle_url: value.lifecycle_notification_url,
                    resource: value.resource,
                });
            }
            match page.next {
                Some(next) => url = self.continuation(&StreamToken::new(next))?,
                None => return Ok(result),
            }
        }
    }
    async fn create_watch(
        &self,
        token: &AccessToken,
        notification_url: &str,
        lifecycle_url: &str,
        client_state: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<MailboxSubscription, EmailApiError> {
        reject_composio_watch(token)?;
        let body = json!({
            "changeType":"created,updated,deleted", "resource":"me/messages",
            "notificationUrl":notification_url, "lifecycleNotificationUrl":lifecycle_url,
            "clientState":client_state, "expirationDateTime":expires_at.to_rfc3339(),
        });
        let result = self
            .request(
                token,
                Method::POST,
                self.endpoint(&["subscriptions"])?,
                Some(&body),
            )
            .await?;
        subscription(read_json(result).await?)
    }

    async fn renew_watch(
        &self,
        token: &AccessToken,
        id: &ProviderId,
        expires_at: DateTime<Utc>,
    ) -> Result<MailboxSubscription, EmailApiError> {
        reject_composio_watch(token)?;
        let body = json!({"expirationDateTime":expires_at.to_rfc3339()});
        let result = self
            .request(
                token,
                Method::PATCH,
                self.endpoint(&["subscriptions", id.as_str()])?,
                Some(&body),
            )
            .await?;
        subscription(read_json(result).await?)
    }

    async fn remove_watch(
        &self,
        token: &AccessToken,
        id: &ProviderId,
    ) -> Result<(), EmailApiError> {
        if token.is_composio() {
            return Ok(());
        }
        match self
            .request(
                token,
                Method::DELETE,
                self.endpoint(&["subscriptions", id.as_str()])?,
                None,
            )
            .await
        {
            Ok(_) | Err(EmailApiError::NotFound) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

/// Graph change notifications cannot be registered through Composio's proxy
/// (Composio links are polled), so a create or renew is refused before any
/// call. Schedulers skip watches for Composio links; this guards the rest.
fn reject_composio_watch(token: &AccessToken) -> Result<(), EmailApiError> {
    provider_transport::require_bearer(token, "Graph change notifications")
        .map(|_| ())
        .map_err(|error| EmailApiError::Permanent {
            message: error.to_string(),
        })
}

fn subscription(value: wire::Subscription) -> Result<MailboxSubscription, EmailApiError> {
    Ok(MailboxSubscription {
        id: ProviderId::new(value.id)?,
        expires_at: value.expiration_date_time,
    })
}
