//! Web search and page fetch for agents and the SDK, behind a vendor port.
//!
//! The domain admits each request against the caller's AI allowance and meters
//! the vendor's credits to them; [`outbound::tavily`] is the vendor adapter.
#![deny(missing_docs)]

pub mod domain;
pub mod inbound;
pub mod outbound;

/// What a caller is told when this deployment has no web search provider.
pub const NOT_AVAILABLE: &str = "Web search is not available in this workspace yet.";

/// Whether this process offers web search: `TAVILY_API_KEY` is set and not
/// blank. Decided once, at the first call (host startup), and never changed:
/// every AI surface asks this before it lists `WebSearch`, `WebFetch` or the
/// SDK's `macro.web` area, so without the key no model is offered them.
#[must_use]
pub fn configured() -> bool {
    static CONFIGURED: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(outbound::tavily::key_configured);
    *CONFIGURED
}
