#![deny(missing_docs)]
//! Workers: workspace items holding server code the AI writes for a person,
//! as a versioned JavaScript module.
//!
//! A worker stores code, never the records it reads. It runs sandboxed as a
//! person (the one who runs it, or for a routine its owner, on a version
//! they approved), with a run-only credential that every other service
//! refuses, and reaches workspace data only through the worker routes,
//! which hold it to its manifest.

pub mod domain;
#[cfg(any(feature = "inbound", feature = "ai_tools"))]
pub mod inbound;
#[cfg(any(feature = "postgres", feature = "tokens", feature = "sandbox"))]
pub mod outbound;
