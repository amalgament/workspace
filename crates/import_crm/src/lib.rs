//! Shared read-only CRM snapshot contracts. Each provider crate
//! (`import_hubspot`, `import_pipedrive`, ...) reads one CRM into this shape
//! through the user's connected-app grant; `import` writes it to Macro.
#![deny(missing_docs)]

/// Pages kept while a read runs, so a stopped read resumes.
pub mod checkpoint;
/// Source models and the read port.
pub mod model;
/// The read session provider readers share.
pub mod outbound;
/// Turning provider JSON into snapshot values.
pub mod read;
