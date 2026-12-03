#![deny(missing_docs)]
//! The content scheduler: posts planned for social accounts, sent at their
//! time through the owner's Composio-connected accounts, and only after the
//! owner approved each one.
//!
//! People and the AI create, edit, cancel and retry posts through
//! [`domain::service::ContentScheduler`]; [`domain::scheduler::PostScheduler`]
//! asks for approval and sends approved posts when they are due, driven by
//! [`inbound::ticker`]. [`domain::platforms`] is the per-platform table.

pub mod domain;
pub mod inbound;
#[cfg(feature = "postgres")]
pub mod outbound;
#[cfg(test)]
mod test_support;
