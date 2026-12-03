//! Read-only Close CRM snapshot: users, leads (as companies) with their
//! contacts, opportunity pipelines with statuses, and opportunities.
#![deny(missing_docs)]

/// Source models and read ports.
pub use import_crm::model;
/// Close's REST reads through the user's connected-app grant.
pub mod client;
