//! Adapters into dashboards: the HTTP router and the agent tools.

#[cfg(feature = "inbound")]
pub mod axum_router;
#[cfg(feature = "ai_tools")]
pub mod toolset;
