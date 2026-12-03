//! Driving adapters: the Axum webhooks router and the AI tools.

#[cfg(feature = "inbound")]
pub mod axum_router;

#[cfg(feature = "toolset")]
pub mod toolset;
