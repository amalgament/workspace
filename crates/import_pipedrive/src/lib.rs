//! Read-only Pipedrive CRM snapshot: users, organizations, persons,
//! pipelines with their stages, and deals.
#![deny(missing_docs)]

/// Source models and read ports.
pub use import_crm::model;
/// Pipedrive's REST reads through the user's connected-app grant.
pub mod client;
