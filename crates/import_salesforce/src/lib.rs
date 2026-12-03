//! Read-only Salesforce snapshot: users, accounts (as companies),
//! contacts, opportunity stages and opportunities.
#![deny(missing_docs)]

/// Source models and read ports.
pub use import_crm::model;
/// Salesforce's REST reads through the user's connected-app grant.
pub mod client;
