//! Read-only GoHighLevel (HighLevel) snapshot of one location: users,
//! businesses, contacts with their custom fields, tags, notes and tasks,
//! opportunity pipelines with stages, and opportunities.
#![deny(missing_docs)]

/// Source models and read ports.
pub use import_crm::model;
/// HighLevel API v2 reads through the user's connected-app grant.
pub mod client;
/// What a read may do, set per deployment.
pub mod settings;
mod snapshot;
