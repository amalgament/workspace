//! Sign-in through the Amalgament platform for MCP clients.
//!
//! `/authorize` sends the browser to the authentication service's
//! `/amalgament/mcp/start?session=<broker session>`. From there the person
//! signs in on the platform (Google or Microsoft, the same account the
//! workspace uses), the platform's launch handoff resolves the bridged Macro
//! user, and the browser comes back to this broker's `/oauth/callback` with a
//! one-time code bound to that broker session. Exchanging the code is a
//! server-to-server redemption ([`PlatformCodeRedeemer`]) that returns the
//! FusionAuth tokens of that same user, minted through the bridge's
//! passwordless pair. Refresh and revocation stay with FusionAuth, so refresh
//! binding and `/revoke` work exactly as before.

use std::sync::Arc;

use crate::domain::{
    models::{RefreshToken, UpstreamLogin},
    ports::{OAuthProvider, UpstreamRevocationFuture, UpstreamTokensFuture},
};

/// Redeems a platform sign-in code for the bridged user's FusionAuth tokens.
/// Implemented by the host over the authentication service's internal API.
pub trait PlatformCodeRedeemer: Send + Sync {
    /// Redeem `code` for the broker `session` it was minted for. Single use.
    fn redeem<'a>(&'a self, code: &'a str, session: &'a str) -> UpstreamTokensFuture<'a>;
}

/// Upstream provider that signs people in through the platform and refreshes
/// and revokes through FusionAuth.
pub struct PlatformSignInProvider {
    start_url: url::Url,
    redeemer: Arc<dyn PlatformCodeRedeemer>,
    tokens: Arc<dyn OAuthProvider>,
}

impl PlatformSignInProvider {
    /// `start_url` is the authentication service's public
    /// `/amalgament/mcp/start`; `tokens` refreshes and revokes.
    pub fn new(
        start_url: &str,
        redeemer: Arc<dyn PlatformCodeRedeemer>,
        tokens: Arc<dyn OAuthProvider>,
    ) -> anyhow::Result<Self> {
        let start_url = url::Url::parse(start_url)?;
        let local = matches!(start_url.host_str(), Some("localhost" | "127.0.0.1"));
        anyhow::ensure!(
            start_url.scheme() == "https" || (local && start_url.scheme() == "http"),
            "the platform sign-in URL must be https"
        );
        anyhow::ensure!(
            start_url.query().is_none() && start_url.fragment().is_none(),
            "the platform sign-in URL takes no query or fragment"
        );
        Ok(Self {
            start_url,
            redeemer,
            tokens,
        })
    }
}

impl OAuthProvider for PlatformSignInProvider {
    /// The platform has one way in, so the requested upstream page is ignored.
    fn construct_authorize_url(
        &self,
        state: &str,
        _login: UpstreamLogin<'_>,
    ) -> anyhow::Result<String> {
        let mut url = self.start_url.clone();
        url.query_pairs_mut().append_pair("session", state);
        Ok(url.to_string())
    }

    fn exchange_authorization_code<'a>(
        &'a self,
        code: &'a str,
        state: &'a str,
    ) -> UpstreamTokensFuture<'a> {
        self.redeemer.redeem(code, state)
    }

    fn refresh_access_token<'a>(
        &'a self,
        refresh_token: &'a RefreshToken,
    ) -> UpstreamTokensFuture<'a> {
        self.tokens.refresh_access_token(refresh_token)
    }

    fn revoke_refresh_token<'a>(
        &'a self,
        refresh_token: &'a RefreshToken,
    ) -> UpstreamRevocationFuture<'a> {
        self.tokens.revoke_refresh_token(refresh_token)
    }
}

#[cfg(test)]
mod test;
