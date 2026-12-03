//! Sends provider API requests (Gmail, Google Calendar, Microsoft Graph)
//! under a [`Credential`].
//!
//! A bearer credential sends the request as built, with
//! `Authorization: Bearer`. A Composio credential rewrites it into a call to
//! Composio's proxy ([`ComposioProxy::execute`]) and rebuilds the provider's
//! answer, so call sites read status, headers and body exactly as before.
//!
//! The process installs its proxy once at startup with [`install_composio`];
//! [`execute`] uses it. Processes that never install one keep working for
//! bearer credentials and answer [`TransportError::NotConfigured`] for
//! Composio ones.

#![deny(missing_docs)]

mod composio;
mod credential;
#[cfg(feature = "env")]
mod env;
mod error;
mod link_accounts;
mod usage;

#[cfg(all(test, feature = "postgres"))]
mod postgres_test;
#[cfg(test)]
mod test;

use std::sync::OnceLock;

pub use composio::{
    BinaryData, COMPOSIO_MAX_BODY_BYTES, COMPOSIO_MAX_DOWNLOAD_BYTES, ComposioProxy,
    ComposioProxyConfig, DEFAULT_COMPOSIO_API_URL, MAX_TOOL_ANSWER_BYTES, ProxyAnswer, ProxyCall,
    ProxyParameter, ToolExecution, ToolMetadata, ToolOutcome,
};
pub use credential::{BearerToken, ComposioAccount, ComposioToolkit, Credential, UnknownToolkit};
#[cfg(feature = "env")]
pub use env::install_composio_from_env;
pub use error::TransportError;
#[cfg(feature = "postgres")]
pub use link_accounts::PgComposioLinkAccounts;
pub use link_accounts::{
    ACTIVE_STATUS, ComposioCredentialError, ComposioLinkAccount, ComposioLinkAccounts,
    LinkAccountsError, composio_credential,
};
#[cfg(feature = "postgres")]
pub use usage::PgUsageRecorder;
pub use usage::{ProxyPurpose, ProxyUsage, UsageRecorder, purpose_of};

static COMPOSIO: OnceLock<ComposioProxy> = OnceLock::new();

/// Install the process's Composio proxy. The first install wins; a later one
/// is refused and returns the rejected proxy.
pub fn install_composio(proxy: ComposioProxy) -> Result<(), ComposioProxy> {
    COMPOSIO.set(proxy)
}

/// The installed Composio proxy, if any.
pub fn installed_composio() -> Option<&'static ComposioProxy> {
    COMPOSIO.get()
}

/// Send `request` under `credential`.
///
/// Bearer: adds the token and sends with the builder's own client, so its
/// timeouts and redirect policy apply. Composio: proxies through the
/// installed [`ComposioProxy`]. Either way a provider's non-2xx answer is an
/// `Ok` response carrying that status.
pub async fn execute(
    credential: &Credential,
    request: reqwest::RequestBuilder,
) -> Result<reqwest::Response, TransportError> {
    match credential {
        Credential::Bearer(token) => request
            .bearer_auth(token.expose_secret())
            .send()
            .await
            .map_err(|error| TransportError::Send(error.without_url())),
        Credential::Composio(account) => {
            let proxy = installed_composio().ok_or(TransportError::NotConfigured)?;
            let request = request
                .build()
                .map_err(|error| TransportError::Build(error.without_url()))?;
            proxy.execute(account, request).await
        }
    }
}

/// Fail with [`TransportError::Unsupported`] for a Composio credential, for
/// operations with no proxy form such as push watches. Callers treat that
/// error as "skip", not as a failure.
pub fn require_bearer<'a>(
    credential: &'a Credential,
    operation: &'static str,
) -> Result<&'a BearerToken, TransportError> {
    match credential {
        Credential::Bearer(token) => Ok(token),
        Credential::Composio(_) => Err(TransportError::Unsupported(operation)),
    }
}
