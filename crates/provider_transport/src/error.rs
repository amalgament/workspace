//! Transport failures.

use std::time::Duration;

/// A provider request that produced no provider answer.
///
/// A provider's own HTTP status, whatever it is, is never an error here: it
/// arrives as the returned response's status, including when it travelled
/// inside Composio's envelope.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    /// The request could not be built.
    #[error("provider request could not be built: {0}")]
    Build(reqwest::Error),
    /// The request could not be sent or its answer not received.
    #[error("provider request failed: {0}")]
    Send(reqwest::Error),
    /// Composio refused the connected account (inactive, revoked, deleted,
    /// unknown); the user must reconnect it.
    #[error("the Composio connected account is not usable")]
    AuthRequired,
    /// Composio itself rate limited the proxy call.
    #[error("Composio rate limited the proxy call")]
    RateLimited {
        /// Composio's `Retry-After`, when it sent one.
        retry_after: Option<Duration>,
    },
    /// Composio failed or answered something unreadable; retrying may help.
    #[error("Composio proxy failed: {0}")]
    Proxy(String),
    /// Composio refused the call itself with a 4xx that sending it again
    /// cannot change (an endpoint off the toolkit's domain, a malformed
    /// call); not an account or rate-limit refusal. The message is
    /// Composio's code and, where known safe, its bounded explanation.
    #[error("Composio refused the call ({status}): {message}")]
    Refused {
        /// Composio's HTTP status.
        status: u16,
        /// Composio's code and bounded explanation, never request content.
        message: String,
    },
    /// A Composio credential was used in a process that did not install the
    /// Composio proxy.
    #[error("the Composio proxy is not configured in this process")]
    NotConfigured,
    /// The operation has no Composio form (push watches, raw uploads).
    #[error("{0} is not supported for Composio connections")]
    Unsupported(&'static str),
    /// The request body, or a binary answer, is larger than the proxy path
    /// carries.
    #[error("{size} bytes exceeds the Composio proxy limit of {limit} bytes")]
    TooLarge {
        /// The size in bytes, or at least that much for a download cut short.
        size: usize,
        /// [`crate::COMPOSIO_MAX_BODY_BYTES`] for a request,
        /// [`crate::COMPOSIO_MAX_DOWNLOAD_BYTES`] for a download.
        limit: usize,
    },
}

impl TransportError {
    /// Whether retrying the same request later may succeed.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Send(_) | Self::RateLimited { .. } | Self::Proxy(_) => true,
            Self::Build(_)
            | Self::AuthRequired
            | Self::Refused { .. }
            | Self::NotConfigured
            | Self::Unsupported(_)
            | Self::TooLarge { .. } => false,
        }
    }
}
