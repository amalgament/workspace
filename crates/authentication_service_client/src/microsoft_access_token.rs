#[cfg(test)]
mod test;

use crate::{
    AuthServiceClient,
    error::{AuthServiceClientError, GenericErrorResponse},
};

/// Secret-bearing response intentionally does not implement Debug.
#[derive(serde::Deserialize)]
pub struct MicrosoftAccessToken {
    pub access_token: String,
    pub scopes: Vec<String>,
    /// Whether authentication served a cached token; `None` from a version
    /// that does not report it.
    #[serde(default)]
    pub cached: Option<bool>,
}

/// Non-secret, owner-bound result of a completed Microsoft OAuth attempt.
#[derive(Debug, serde::Deserialize)]
pub struct CompletedMicrosoftGrant {
    pub calendar_requested: bool,
    pub grant_id: uuid::Uuid,
    pub generation: i64,
    pub owner: uuid::Uuid,
    pub email: String,
    pub tenant_id: String,
    pub mailbox_id: String,
    pub scopes: Vec<String>,
}

impl AuthServiceClient {
    /// Revoke an exact released credential without touching a replacement grant.
    pub async fn revoke_microsoft_grant(
        &self,
        grant_id: uuid::Uuid,
        generation: i64,
        owner: &str,
    ) -> Result<(), AuthServiceClientError> {
        #[derive(serde::Serialize)]
        struct Request<'a> {
            grant_id: uuid::Uuid,
            generation: i64,
            owner: &'a str,
        }
        let response = self
            .client
            .post(format!("{}/internal/revoke_microsoft_grant", self.url))
            .timeout(std::time::Duration::from_secs(30))
            .json(&Request {
                grant_id,
                generation,
                owner,
            })
            .send()
            .await
            .map_err(send_failed)?;
        if response.status() == reqwest::StatusCode::NO_CONTENT {
            Ok(())
        } else {
            Err(unexpected_status(response.status()))
        }
    }
    pub async fn completed_microsoft_grant(
        &self,
        attempt_id: uuid::Uuid,
        owner: uuid::Uuid,
    ) -> Result<CompletedMicrosoftGrant, AuthServiceClientError> {
        let response = self
            .client
            .get(format!("{}/internal/microsoft_grant", self.url))
            .query(&[("attempt_id", attempt_id), ("owner", owner)])
            .send()
            .await
            .map_err(send_failed)?;
        match response.status() {
            reqwest::StatusCode::OK => response.json().await.map_err(undecodable),
            reqwest::StatusCode::FORBIDDEN => Err(AuthServiceClientError::Forbidden),
            reqwest::StatusCode::NOT_FOUND => Err(AuthServiceClientError::NotFound),
            status => Err(unexpected_status(status)),
        }
    }
    /// Obtain a token exclusively for cleaning up an already-frozen inbox.
    pub async fn get_microsoft_disconnect_token(
        &self,
        link_id: uuid::Uuid,
        generation: i64,
        sync_generation: i64,
    ) -> Result<MicrosoftAccessToken, AuthServiceClientError> {
        let response = self
            .client
            .get(format!("{}/internal/microsoft_disconnect_token", self.url))
            .timeout(std::time::Duration::from_secs(60))
            .query(&[
                ("link_id", link_id.to_string()),
                ("generation", generation.to_string()),
                ("sync_generation", sync_generation.to_string()),
            ])
            .send()
            .await
            .map_err(send_failed)?;
        match response.status() {
            reqwest::StatusCode::OK => {
                let token: MicrosoftAccessToken = response.json().await.map_err(undecodable)?;
                if token.access_token.is_empty() {
                    return Err(generic(
                        "authentication service returned an empty Microsoft access token".into(),
                    ));
                }
                Ok(token)
            }
            reqwest::StatusCode::UNAUTHORIZED => Err(AuthServiceClientError::Unauthorized),
            reqwest::StatusCode::FORBIDDEN => Err(AuthServiceClientError::Forbidden),
            reqwest::StatusCode::NOT_FOUND => Err(AuthServiceClientError::NotFound),
            status => Err(unexpected_status(status)),
        }
    }
    /// Fetch a token bound to an existing Outlook link and its current grant
    /// generation. Owner and mailbox address are resolved by authentication.
    pub async fn get_microsoft_access_token(
        &self,
        link_id: uuid::Uuid,
        generation: i64,
        sync_generation: i64,
        force_refresh: bool,
    ) -> Result<MicrosoftAccessToken, AuthServiceClientError> {
        let response = self
            .client
            .get(format!("{}/internal/microsoft_access_token", self.url))
            .timeout(std::time::Duration::from_secs(60))
            .query(&[
                ("link_id", link_id.to_string()),
                ("generation", generation.to_string()),
                ("sync_generation", sync_generation.to_string()),
                ("force_refresh", force_refresh.to_string()),
            ])
            .send()
            .await
            .map_err(send_failed)?;
        // Lands on the caller's token span when it declares the field.
        tracing::Span::current().record(
            "http.response.status_code",
            i64::from(response.status().as_u16()),
        );
        match response.status() {
            reqwest::StatusCode::OK => {
                let token: MicrosoftAccessToken = response.json().await.map_err(undecodable)?;
                if token.access_token.is_empty() {
                    return Err(generic(
                        "authentication service returned an empty Microsoft access token".into(),
                    ));
                }
                Ok(token)
            }
            reqwest::StatusCode::UNAUTHORIZED => Err(AuthServiceClientError::Unauthorized),
            reqwest::StatusCode::FORBIDDEN => Err(AuthServiceClientError::Forbidden),
            reqwest::StatusCode::NOT_FOUND => Err(AuthServiceClientError::NotFound),
            status => Err(unexpected_status(status)),
        }
    }
}

/// Why a call never produced a usable answer, kept in the error so the caller
/// can log the real cause. The URL is left out: its query names the link.
fn send_failed(error: reqwest::Error) -> AuthServiceClientError {
    generic(format!(
        "authentication service unreachable: {}",
        error_chain(&error.without_url())
    ))
}

fn undecodable(error: reqwest::Error) -> AuthServiceClientError {
    generic(format!(
        "authentication service answer could not be read: {}",
        error_chain(&error.without_url())
    ))
}

fn unexpected_status(status: reqwest::StatusCode) -> AuthServiceClientError {
    generic(format!("authentication service answered {status}"))
}

fn generic(message: String) -> AuthServiceClientError {
    AuthServiceClientError::Generic(GenericErrorResponse { message })
}

/// The error and each of its sources, outermost first: reqwest's own text is
/// only "error sending request", and the cause (DNS, refused, timed out) is
/// in its sources.
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}
