//! What drives the content scheduler: the round ticker, the HTTP routes and
//! the AI tools, and the post shape they share.

#[cfg(feature = "axum")]
pub mod axum_router;
pub mod ticker;
#[cfg(feature = "ai_tools")]
pub mod toolset;
pub mod view;
