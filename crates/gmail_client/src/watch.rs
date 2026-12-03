use crate::error::{decode_json_response, unsuccessful_response};
use crate::{GmailApiHttpError, GmailClient};
use models_email::gmail::WatchRequest;
use models_email::gmail::history::WatchResponse;
use provider_transport::Credential;

/// Registers a user for Gmail push notifications.
#[tracing::instrument(skip(client, access_token), err)]
pub(crate) async fn register_watch(
    client: &GmailClient,
    access_token: &Credential,
) -> Result<WatchResponse, GmailApiHttpError> {
    provider_transport::require_bearer(access_token, "Gmail push watches")
        .map_err(GmailApiHttpError::from_transport)?;
    let request = WatchRequest {
        topic_name: client.subscription_topic.clone().ok_or_else(|| {
            GmailApiHttpError::InvalidResponse("Gmail watch topic is not configured".to_owned())
        })?,
    };
    let response = provider_transport::execute(
        access_token,
        client
            .inner
            .post(format!("{}/users/me/watch", client.base_url))
            .json(&request),
    )
    .await
    .map_err(GmailApiHttpError::from_transport)?;

    if !response.status().is_success() {
        return Err(unsuccessful_response(response).await);
    }

    decode_json_response(response).await
}

/// Stops push notifications for a user's Gmail inbox.
#[tracing::instrument(skip(client, access_token), err)]
pub(crate) async fn stop_watch(
    client: &GmailClient,
    access_token: &Credential,
) -> Result<(), GmailApiHttpError> {
    provider_transport::require_bearer(access_token, "Gmail push watches")
        .map_err(GmailApiHttpError::from_transport)?;
    let response = provider_transport::execute(
        access_token,
        client
            .inner
            .post(format!("{}/users/me/stop", client.base_url))
            .header("Content-Length", "0"),
    )
    .await
    .map_err(GmailApiHttpError::from_transport)?;

    if !response.status().is_success() {
        return Err(unsuccessful_response(response).await);
    }

    Ok(())
}

#[cfg(test)]
mod test;
