use crate::error::{decode_json_response, unsuccessful_response};
use crate::{GmailApiHttpError, GmailClient};
use models_email::gmail::GmailUserProfile;
use provider_transport::Credential;

#[tracing::instrument(skip(client, access_token), err)]
pub(crate) async fn get_profile(
    client: &GmailClient,
    access_token: &Credential,
) -> Result<GmailUserProfile, GmailApiHttpError> {
    let response = provider_transport::execute(
        access_token,
        client
            .inner
            .get(format!("{}/users/me/profile", client.base_url)),
    )
    .await
    .map_err(GmailApiHttpError::from_transport)?;

    if !response.status().is_success() {
        return Err(unsuccessful_response(response).await);
    }

    decode_json_response(response).await
}

#[cfg(test)]
mod test;
