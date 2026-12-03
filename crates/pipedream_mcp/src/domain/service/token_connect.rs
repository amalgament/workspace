//! Connecting an app with a pasted API key or token.
//!
//! The token goes straight to the connections provider, which stores it as a
//! connected account; the account is then verified and recorded exactly as a
//! finished consent flow is ([`complete_pipedream_connection`]). Nothing here
//! stores or logs the token.

use super::connect::{PipedreamConnectError, delete_replaced, verify_account};
use crate::domain::models::{MacroUserIdStr, PipedreamConnection, ProviderToken};
use crate::domain::ports::{
    ConnectionStore, ConnectorOverlays, PipedreamConnect, ProviderAccounts, TokenConnect,
    TokenConnectError,
};

#[cfg(test)]
mod test;

/// Longest provider account id accepted.
const MAX_PROVIDER_ACCOUNT: usize = 128;

/// What the user handed over to connect an app.
#[derive(Debug)]
pub struct TokenConnection<'a> {
    /// The connections provider's app slug.
    pub app_slug: &'a str,
    /// The pasted key or token.
    pub token: &'a ProviderToken,
    /// The provider account the token is scoped to, for apps whose API
    /// needs it named (a HighLevel location id).
    pub provider_account: Option<&'a str>,
    /// Display name for the connection.
    pub server_name: Option<&'a str>,
}

/// Why a token connection failed.
#[derive(Debug, thiserror::Error)]
pub enum TokenConnectionError {
    /// The provider account id is not one an app would issue.
    #[error("that account id is not valid")]
    InvalidProviderAccount,
    /// The provider could not take the token.
    #[error(transparent)]
    Token(#[from] TokenConnectError),
    /// The new account could not be recorded.
    #[error(transparent)]
    Complete(#[from] PipedreamConnectError),
    /// Anything else.
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

/// Delete an account that holds a token but was never recorded.
async fn delete_unrecorded<P: PipedreamConnect>(provider: &P, account_id: &str) {
    if let Err(error) = provider.delete_account(account_id).await {
        tracing::warn!(error = ?error, %account_id, "failed to delete an unrecorded token account");
    }
}

/// A provider account id as an app issues it: letters, digits, `-` and `_`.
fn valid_provider_account(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_PROVIDER_ACCOUNT
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
}

/// Hand `request.token` to the provider as a new connected account for
/// `user_id`, then record the connection and its provider account together.
/// A new account that cannot be recorded is deleted, and the account a
/// recorded one replaces is deleted, so no token outlives its connection.
#[tracing::instrument(skip(store, provider, request), fields(app = %request.app_slug), err)]
pub async fn connect_with_token<S, P>(
    store: &S,
    provider: &P,
    user_id: &MacroUserIdStr<'static>,
    request: TokenConnection<'_>,
) -> Result<PipedreamConnection, TokenConnectionError>
where
    S: ConnectionStore + ConnectorOverlays + ProviderAccounts,
    P: PipedreamConnect + TokenConnect,
    anyhow::Error: From<S::Err>,
{
    let provider_account = request.provider_account.map(str::trim);
    if provider_account.is_some_and(|value| !valid_provider_account(value)) {
        return Err(TokenConnectionError::InvalidProviderAccount);
    }
    let account_id = provider
        .connect_with_token(
            &provider.external_user_id(user_id),
            request.app_slug,
            request.token,
            provider_account,
        )
        .await?;
    let verified = match verify_account(
        store,
        store,
        provider,
        user_id,
        &account_id,
        request.server_name,
    )
    .await
    {
        Ok(verified) => verified,
        Err(error) => {
            delete_unrecorded(provider, &account_id).await;
            return Err(error.into());
        }
    };
    if let Err(error) = store
        .save_with_provider_account(&verified.record, provider_account)
        .await
    {
        delete_unrecorded(provider, &account_id).await;
        return Err(error.into());
    }
    delete_replaced(provider, &verified).await;
    let record = verified.record;
    Ok(record)
}
