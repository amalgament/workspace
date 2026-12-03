//! Data feeds into the CRM: programs that keep contacts and pipeline entries
//! current from outside systems, with nobody watching each write.
//!
//! A contact is found again by what names it ([`models::Identity`]: an
//! outside system's id, then an email, then a phone) and is never merged or
//! overwritten on an uncertain match: that becomes a review item a person
//! resolves. A pipeline entry is found by one key field. Nothing here
//! contacts anyone, and do-not-contact is only ever made stricter.

mod matching;
pub mod models;
pub mod normalize;
pub mod ports;
pub mod service;
pub mod stages;

#[cfg(test)]
mod test;

pub use models::{
    ContactOutcome, ContactUpserted, DoNotContact, EntryOutcome, EntryUpserted, ExternalId,
    FeedError, FeedOrigin, Identity, IdentityKind, PipelineFacts, ReviewItem, ReviewKind,
    ReviewListed, ReviewResolution, StageMove, StageRule, UpsertContact, UpsertEntry,
};
pub use normalize::sensitive_field;
pub use ports::{CrmFeedService, FeedRepo};
pub use service::CrmFeedServiceImpl;
