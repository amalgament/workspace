//! MCP sign-in through the Amalgament platform. The MCP OAuth broker trades
//! the one-time code the authentication service handed the browser for the
//! FusionAuth tokens of the bridged user who signed in on the platform.

use crate::AuthServiceClient;
use crate::ai_billing::error_for_status;
use crate::error::{AuthServiceClientError, GenericErrorResponse};

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct RedeemRequest<'a> {
    code: &'a str,
    session: &'a str,
}

/// FusionAuth tokens for the bridged user. Never logged: `Debug` is redacted.
#[derive(Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpPlatformTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: u64,
}

impl std::fmt::Debug for McpPlatformTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpPlatformTokens")
            .field("expires_in", &self.expires_in)
            .finish_non_exhaustive()
    }
}

impl AuthServiceClient {
    /// Redeem the code the broker's callback received, for the broker session
    /// it was minted for. Single use; a code for another session is refused.
    #[tracing::instrument(skip_all, err)]
    pub async fn amalgament_redeem_mcp_code(
        &self,
        code: &str,
        session: &str,
    ) -> Result<McpPlatformTokens, AuthServiceClientError> {
        let res = self
            .client
            .post(format!("{}/internal/amalgament/mcp/redeem", self.url))
            .json(&RedeemRequest { code, session })
            .send()
            .await
            .map_err(|e| AuthServiceClientError::RequestBuildError {
                details: e.to_string(),
            })?;
        match res.status() {
            reqwest::StatusCode::OK => res.json().await.map_err(|e| {
                AuthServiceClientError::Generic(GenericErrorResponse {
                    message: e.to_string(),
                })
            }),
            _ => Err(error_for_status(res).await),
        }
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct CurrentRequest<'a> {
    user_id: &'a str,
    client_id: &'a str,
}

#[derive(serde::Deserialize)]
struct CurrentResponse {
    current: bool,
}

impl AuthServiceClient {
    /// Whether the person an MCP access token names may still hold an MCP
    /// grant (the bridge's membership recheck). An error means no answer.
    #[tracing::instrument(skip_all, err)]
    pub async fn amalgament_mcp_holder_current(
        &self,
        user_id: &str,
        client_id: &str,
    ) -> Result<bool, AuthServiceClientError> {
        let res = self
            .client
            .post(format!("{}/internal/amalgament/mcp/current", self.url))
            .json(&CurrentRequest { user_id, client_id })
            .send()
            .await
            .map_err(|e| AuthServiceClientError::RequestBuildError {
                details: e.to_string(),
            })?;
        match res.status() {
            reqwest::StatusCode::OK => res
                .json::<CurrentResponse>()
                .await
                .map(|body| body.current)
                .map_err(|e| {
                    AuthServiceClientError::Generic(GenericErrorResponse {
                        message: e.to_string(),
                    })
                }),
            _ => Err(error_for_status(res).await),
        }
    }
}
