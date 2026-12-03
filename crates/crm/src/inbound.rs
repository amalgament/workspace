//! Inbound adapters for the CRM domain.

#[cfg(feature = "axum")]
pub mod axum_extractors;
#[cfg(feature = "axum")]
pub mod axum_router;
#[cfg(feature = "call_link")]
pub mod call_archived;
/// Do-not-contact routes.
#[cfg(all(feature = "axum", feature = "dnd"))]
pub mod dnd_router;
#[cfg(feature = "ai_tools")]
pub mod toolset;
/// The public end of unsubscribe links.
#[cfg(all(feature = "axum", feature = "dnd"))]
pub mod unsubscribe_router;

/// Pipeline routes.
#[cfg(feature = "axum")]
pub mod pipelines;

/// Pipeline entry, field and CSV routes addressed by name.
#[cfg(feature = "axum")]
pub mod pipeline_workflows;
