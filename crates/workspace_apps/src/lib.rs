#![cfg_attr(test, recursion_limit = "256")]
#![deny(missing_docs)]
//! Apps: workspace items holding a custom screen the AI writes for a person,
//! as versioned HTML, CSS and JS.
//!
//! An app stores code and named queries, never the records they read. The
//! web host runs the code in a sandboxed frame with no network access; the
//! frame reaches data only through the host's bridge, which calls the
//! workspace's own APIs as the viewer. The named queries run here, as the
//! viewer, inside the app's team.

pub mod domain;
pub mod example;
#[cfg(any(feature = "inbound", feature = "ai_tools"))]
pub mod inbound;
#[cfg(any(
    feature = "postgres",
    feature = "rate_limit",
    feature = "databases",
    feature = "tasks"
))]
pub mod outbound;
