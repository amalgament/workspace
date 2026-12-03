use thiserror::Error;

/// The credential provider API requests run under: a bearer token, or a
/// Composio connected account whose requests go through Composio's proxy.
/// `AccessToken::new(token)` builds the bearer form.
pub use provider_transport::Credential as AccessToken;

/// How far back, in days, a Composio link's first mail sync reaches. Every
/// proxied call costs money, so a Composio link imports its recent mail only:
/// Gmail backfill lists threads received in this window, and an Outlook
/// folder's first delta walk filters on `receivedDateTime`.
pub const COMPOSIO_BACKFILL_WINDOW_DAYS: i64 = 30;

/// Controls whether a token may come from a cache or must be refreshed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TokenFreshness {
    /// A valid cached token may be returned.
    #[default]
    Cached,
    /// The provider grant must be checked by fetching a fresh token.
    Fresh,
}

/// A provider-neutral token acquisition failure.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum TokenError {
    /// The grant is absent or revoked and the user must reconnect it.
    #[error("email provider authorization is required")]
    ReauthRequired,
    /// Token acquisition failed temporarily and may be retried.
    #[error("access token acquisition failed temporarily: {message}")]
    Transient {
        /// A sanitized diagnostic suitable for logs.
        message: String,
    },
    /// Token acquisition failed permanently for a reason other than reauthorization.
    #[error("access token acquisition failed: {message}")]
    Permanent {
        /// A sanitized diagnostic suitable for logs.
        message: String,
    },
}

#[cfg(test)]
mod test;
