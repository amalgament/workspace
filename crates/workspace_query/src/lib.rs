#![cfg_attr(test, recursion_limit = "256")]
#![deny(missing_docs)]
//! Typed, named queries over workspace records, run as the viewing person.
//!
//! Every read goes through Soup, the access-checked listing the workspace
//! itself uses, so a query never counts or lists a record its viewer cannot
//! open. A query stores what to ask, never the answer: each run returns the
//! value, the time it was computed, the records behind it, and the inputs it
//! depends on so a later refresh can match changes to it.

pub mod domain;

pub use domain::models::{
    GroupCount, ListSort, ListedRecord, PropertyFilter, PropertyMatch, QueryDependencies,
    QueryError, QueryFilters, QueryKind, QueryResult, QuerySpec, QueryValue, RecordRef,
    RecordSource, Viewer,
};
pub use domain::ports::WorkspaceQueryService;
pub use domain::service::WorkspaceQueryImpl;
