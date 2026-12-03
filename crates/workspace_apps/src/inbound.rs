//! HTTP and AI tool adapters for apps.

#[cfg(feature = "inbound")]
pub mod axum_router;
#[cfg(feature = "ai_tools")]
pub mod toolset;
