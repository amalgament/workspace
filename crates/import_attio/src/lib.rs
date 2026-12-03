//! Read-only Attio snapshot: workspace members, companies, people, and
//! deals with their stages.
#![deny(missing_docs)]

/// Source models and read ports.
pub use import_crm::model;
/// Attio's REST reads through the user's connected-app grant.
pub mod client;
