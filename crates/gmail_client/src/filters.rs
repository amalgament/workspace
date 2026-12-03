use crate::error::{decode_json_response, unsuccessful_response};
use crate::{GmailApiHttpError, GmailClient};
use models_email::gmail::filters::{Filter, ListFiltersResponse};
use provider_transport::Credential;

/// Creates a Gmail filter from the supplied wire request.
#[tracing::instrument(skip(client, access_token), err)]
pub(crate) async fn create_filter(
    client: &GmailClient,
    access_token: &Credential,
    filter: Filter,
) -> Result<Filter, GmailApiHttpError> {
    let response = provider_transport::execute(
        access_token,
        client
            .inner
            .post(format!("{}/users/me/settings/filters", client.base_url))
            .json(&filter),
    )
    .await
    .map_err(GmailApiHttpError::from_transport)?;

    if !response.status().is_success() {
        return Err(unsuccessful_response(response).await);
    }

    decode_json_response(response).await
}

/// Lists all raw Gmail filters for the user.
#[tracing::instrument(skip(client, access_token), err)]
pub(crate) async fn list_filters(
    client: &GmailClient,
    access_token: &Credential,
) -> Result<Vec<Filter>, GmailApiHttpError> {
    let response = provider_transport::execute(
        access_token,
        client
            .inner
            .get(format!("{}/users/me/settings/filters", client.base_url)),
    )
    .await
    .map_err(GmailApiHttpError::from_transport)?;

    if !response.status().is_success() {
        return Err(unsuccessful_response(response).await);
    }

    let response = decode_json_response::<ListFiltersResponse>(response).await?;
    Ok(response.filter)
}

/// Deletes a Gmail filter by provider ID.
#[tracing::instrument(skip(client, access_token), err)]
pub(crate) async fn delete_filter(
    client: &GmailClient,
    access_token: &Credential,
    filter_id: &str,
) -> Result<(), GmailApiHttpError> {
    let response = provider_transport::execute(
        access_token,
        client.inner.delete(format!(
            "{}/users/me/settings/filters/{filter_id}",
            client.base_url
        )),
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
