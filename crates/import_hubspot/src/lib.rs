//! Read-only HubSpot CRM snapshot: owners, companies, contacts, deal
//! pipelines and deals.
#![deny(missing_docs)]

/// Source models and read ports.
pub use import_crm::model;
/// HubSpot's REST reads through the user's connected-app grant.
pub mod client;
