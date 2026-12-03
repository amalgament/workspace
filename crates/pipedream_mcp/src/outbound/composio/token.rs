//! Connecting a toolkit whose auth is an API key or bearer token: the user
//! pastes the token, and Composio stores it as a connected account through
//! a custom (non-Composio-managed) auth config.
//!
//! The toolkit names the fields a connection needs
//! (`auth_config_details[].fields.connected_account_initiation`); the token
//! fills its one secret field, the provider account the person named (a
//! HighLevel Location ID, `location_id`) fills a single other field, and a
//! toolkit that needs more is refused with the fields it named rather than
//! guessed at.
//!
//! Docs (under <https://docs.composio.dev>):
//! `/reference/api-reference/toolkits/getToolkitsBySlug`,
//! `/reference/api-reference/auth-configs/postAuthConfigs`,
//! `/reference/api-reference/connected-accounts/postConnectedAccounts`.

use super::{CUSTOM_AUTH, ComposioClient, CreatedAuthConfig, is_toolkit_slug, json};
use crate::domain::models::ProviderToken;
use crate::domain::ports::{TokenConnect, TokenConnectError};
use anyhow::Context;
use serde::Deserialize;

/// Composio's auth schemes that are a pasted token, in preference order.
pub(super) const TOKEN_SCHEMES: [&str; 2] = ["API_KEY", "BEARER_TOKEN"];

impl TokenConnect for ComposioClient {
    #[tracing::instrument(skip(self, external_user_id, token), err)]
    async fn connect_with_token(
        &self,
        external_user_id: &str,
        app_slug: &str,
        token: &ProviderToken,
        account: Option<&str>,
    ) -> Result<String, TokenConnectError> {
        if !is_toolkit_slug(app_slug) {
            return Err(TokenConnectError::Unsupported(app_slug.to_owned()));
        }
        let app_slug = super::toolkit_slug(app_slug);
        let response = self
            .request(reqwest::Method::GET, &format!("/toolkits/{app_slug}"))
            .send()
            .await
            .context("retrieving Composio toolkit")?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(TokenConnectError::Unsupported(app_slug.to_owned()));
        }
        let toolkit: ToolkitAuth = json(response).await?;
        let (scheme, field, account_field) = token_field(app_slug, &toolkit, account)?;
        let auth_config_id = self.token_auth_config(app_slug, scheme).await?;

        let mut val = serde_json::json!({ "status": "ACTIVE" });
        val[field.as_str()] = serde_json::json!(token.expose());
        if let (Some(name), Some(account)) = (account_field, account) {
            val[name.as_str()] = serde_json::json!(account);
        }
        let response = self
            .request(reqwest::Method::POST, "/connected_accounts")
            .json(&serde_json::json!({
                "auth_config": { "id": auth_config_id },
                "connection": {
                    "user_id": external_user_id,
                    "state": { "authScheme": scheme, "val": val },
                },
            }))
            .send()
            .await
            .context("creating Composio connected account")?;
        // Composio checks API key and bearer credentials with the app before
        // storing them; a refusal is the token's fault, not ours.
        if response.status() == reqwest::StatusCode::BAD_REQUEST {
            tracing::warn!(status = %response.status(), "Composio refused the pasted token");
            return Err(TokenConnectError::Rejected);
        }
        let created: CreatedAccount = json(response).await?;
        Ok(created.id)
    }
}

impl ComposioClient {
    /// The project's enabled auth config for `app_slug` under `scheme`,
    /// creating a custom one when there is none.
    async fn token_auth_config(
        &self,
        app_slug: &str,
        scheme: &str,
    ) -> Result<String, TokenConnectError> {
        let configs = self.auth_configs(app_slug).await?;
        if let Some(config) = configs.into_iter().find(|config| {
            config.status.as_deref() != Some("DISABLED")
                && config.auth_scheme.as_deref() == Some(scheme)
        }) {
            return Ok(config.id);
        }
        let response = self
            .request(reqwest::Method::POST, "/auth_configs")
            .json(&serde_json::json!({
                "toolkit": { "slug": app_slug },
                "auth_config": {
                    "type": CUSTOM_AUTH,
                    "authScheme": scheme,
                    "credentials": {},
                },
            }))
            .send()
            .await
            .context("creating Composio custom auth config")?;
        let created: CreatedAuthConfig = json(response).await?;
        Ok(created.auth_config.id)
    }
}

/// The token scheme `toolkit` connects with, the field the token fills, and
/// the one other required field `account` fills, when there is one.
fn token_field<'a>(
    app_slug: &str,
    toolkit: &'a ToolkitAuth,
    account: Option<&str>,
) -> Result<(&'static str, String, Option<String>), TokenConnectError> {
    let (scheme, details) = TOKEN_SCHEMES
        .iter()
        .find_map(|scheme| {
            toolkit
                .auth_config_details
                .iter()
                .find(|details| details.mode.eq_ignore_ascii_case(scheme))
                .map(|details| (*scheme, details))
        })
        .ok_or_else(|| TokenConnectError::Unsupported(app_slug.to_owned()))?;
    let required: &'a [AuthField] = &details.fields.connected_account_initiation.required;
    let secrets: Vec<&AuthField> = required.iter().filter(|field| field.is_secret).collect();
    let token = match (secrets.as_slice(), required) {
        ([secret], _) => *secret,
        ([], [only]) => only,
        _ => {
            return Err(TokenConnectError::MissingFields(
                required.iter().map(AuthField::label).collect(),
            ));
        }
    };
    let others: Vec<&AuthField> = required
        .iter()
        .filter(|field| field.name != token.name)
        .collect();
    match (others.as_slice(), account) {
        ([], _) => Ok((scheme, token.name.clone(), None)),
        ([other], Some(_)) if !other.is_secret => {
            Ok((scheme, token.name.clone(), Some(other.name.clone())))
        }
        _ => Err(TokenConnectError::MissingFields(
            others.iter().map(|field| field.label()).collect(),
        )),
    }
}

// -- wire types ---------------------------------------------------------------

#[derive(Deserialize)]
struct ToolkitAuth {
    #[serde(default)]
    auth_config_details: Vec<AuthDetails>,
}

#[derive(Deserialize)]
struct AuthDetails {
    mode: String,
    fields: AuthFields,
}

#[derive(Deserialize)]
struct AuthFields {
    connected_account_initiation: FieldGroup,
}

#[derive(Deserialize)]
struct FieldGroup {
    #[serde(default)]
    required: Vec<AuthField>,
}

#[derive(Deserialize)]
struct AuthField {
    name: String,
    #[serde(default, rename = "displayName")]
    display_name: Option<String>,
    #[serde(default)]
    is_secret: bool,
}

impl AuthField {
    fn label(&self) -> String {
        self.display_name
            .clone()
            .filter(|label| !label.trim().is_empty())
            .unwrap_or_else(|| self.name.clone())
    }
}

#[derive(Deserialize)]
struct CreatedAccount {
    id: String,
}

#[cfg(test)]
mod test;
