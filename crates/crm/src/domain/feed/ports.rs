//! What feeds need from storage, and what they offer.

use uuid::Uuid;

use crate::domain::dnd::AddressKind;

use super::models::{
    ContactUpserted, EntryUpserted, FeedError, FeedOrigin, Identity, PipelineFacts, ReviewItem,
    ReviewKind, ReviewListed, ReviewResolution, UpsertContact, UpsertEntry,
};

/// A stored identity that an incoming one equals, and the contact holding it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedIdentity {
    /// The identity matched.
    pub identity: Identity,
    /// The contact holding it.
    pub contact_id: Uuid,
    /// Whether the contact or its company is hidden.
    pub hidden: bool,
}

/// A contact to add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewContact {
    /// Their name, when one was given.
    pub name: Option<String>,
    /// Their email, when they have one.
    pub email: Option<String>,
    /// Whether that email is on a personal provider.
    pub personal: bool,
    /// How they are known.
    pub identities: Vec<Identity>,
    /// A person said this is someone new beside the contacts it might have
    /// been, so an identifier one of them holds is no reason not to add
    /// them. An email another contact holds stays with that contact.
    pub shared: bool,
    /// The person the write acts for.
    pub confirmed_by: String,
    /// Whether that person may see hidden companies.
    pub include_hidden: bool,
}

/// A person's answer to a review item, as storage writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewAnswer {
    /// Drop it.
    Dismiss,
    /// It is this contact: they gain what came in and lacked.
    Contact {
        /// The contact.
        contact: Uuid,
        /// What came in.
        identities: Vec<Identity>,
        /// The name that came in.
        name: Option<String>,
        /// The email that came in.
        email: Option<String>,
        /// Whether that email is on a personal provider.
        personal: bool,
        /// Whether the person may see hidden contacts.
        include_hidden: bool,
    },
    /// It is someone new.
    New(NewContact),
}

/// What answering a review item did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolved {
    /// Closed; the contact chosen or added, if any.
    Done(Option<Uuid>),
    /// It was not open. Nothing was written.
    NotOpen,
    /// The contact is not the team's, or hidden from the person. Nothing
    /// was written and the item stays open.
    NotTheirs,
    /// The new contact's company is hidden from the person; as above.
    Hidden,
    /// The team's CRM is off; as above.
    CrmOff,
    /// Something else changed the same contact meanwhile; as above.
    Raced,
}

/// What adding a contact did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Added {
    /// The new contact.
    Created(Uuid),
    /// Someone holding one of the identities appeared first; nothing was
    /// added. Match again.
    Raced,
    /// The company it would go to is hidden from the person.
    Hidden,
    /// The team's CRM is off.
    CrmOff,
}

/// A review item to open.
#[derive(Debug, Clone, PartialEq)]
pub struct NewReview {
    /// The team.
    pub team: Uuid,
    /// What it is about.
    pub kind: ReviewKind,
    /// Why it is left for a person.
    pub reason: &'static str,
    /// The pipeline, for an entry.
    pub pipeline_id: Option<Uuid>,
    /// What came in.
    pub incoming: serde_json::Value,
    /// The contacts or entries it might be.
    pub candidates: Vec<Uuid>,
    /// What makes it the same question when asked again.
    pub question: String,
    /// Who and what asked.
    pub origin: FeedOrigin,
}

/// Feed storage. Every method is scoped to one team: no row of another team
/// is read, matched or written.
pub trait FeedRepo: Send + Sync + 'static {
    /// The adapter's error.
    type Err: std::error::Error + Send + Sync + 'static;

    /// Whether the team's CRM is on: every team has one.
    fn crm_enabled(&self, team: Uuid) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Whether `user`, on `team`, may use its CRM records: an owner or admin,
    /// or a member the team gave CRM access.
    fn member_has_crm_access(
        &self,
        team: Uuid,
        user: &str,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// The team's stored identities equal to any of `identities`, and the
    /// team's contacts whose own email is one of the emails among them.
    fn matches(
        &self,
        team: Uuid,
        identities: &[Identity],
    ) -> impl Future<Output = Result<Vec<MatchedIdentity>, Self::Err>> + Send;

    /// Add a contact with its identities, unless the team already holds one
    /// of them.
    fn add_contact(
        &self,
        team: Uuid,
        contact: &NewContact,
    ) -> impl Future<Output = Result<Added, Self::Err>> + Send;

    /// Attach `identities` to the team's `contact`. One already held (by
    /// this contact, or an email or outside id by another) is left as it is.
    fn attach(
        &self,
        team: Uuid,
        contact: Uuid,
        identities: &[Identity],
        confirmed_by: &str,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Give the team's `contact` a name when it has none.
    fn fill_name(
        &self,
        team: Uuid,
        contact: Uuid,
        name: &str,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// The emails and phones the team holds for `contact`.
    fn contact_addresses(
        &self,
        team: Uuid,
        contact: Uuid,
    ) -> impl Future<Output = Result<Vec<(AddressKind, String)>, Self::Err>> + Send;

    /// What to call each of the team's `contacts`: its name, else its
    /// email, else a phone.
    fn contact_labels(
        &self,
        team: Uuid,
        contacts: &[Uuid],
    ) -> impl Future<Output = Result<Vec<(Uuid, Option<String>)>, Self::Err>> + Send;

    /// Whether any of the team's `contacts` is hidden, or in a hidden
    /// company.
    fn any_hidden(
        &self,
        team: Uuid,
        contacts: &[Uuid],
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// What an entry upsert with this idempotency key was told, when one
    /// was within the last seven days.
    fn remembered(
        &self,
        team: Uuid,
        pipeline: Uuid,
        key: &str,
    ) -> impl Future<Output = Result<Option<serde_json::Value>, Self::Err>> + Send;

    /// Keep what an entry upsert with this idempotency key was told, and
    /// drop the team's answers older than seven days.
    fn remember(
        &self,
        team: Uuid,
        pipeline: Uuid,
        key: &str,
        answer: &serde_json::Value,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Open a review item, or answer the open one asking the same
    /// question; `None` when the team already has
    /// [`super::models::MAX_OPEN_REVIEWS`] open.
    fn open_review(
        &self,
        review: &NewReview,
    ) -> impl Future<Output = Result<Option<Uuid>, Self::Err>> + Send;

    /// The team's open review items, oldest first; without those about a
    /// hidden contact unless `include_hidden`.
    fn open_reviews(
        &self,
        team: Uuid,
        include_hidden: bool,
    ) -> impl Future<Output = Result<Vec<ReviewItem>, Self::Err>> + Send;

    /// One of the team's review items.
    fn review(
        &self,
        team: Uuid,
        id: Uuid,
    ) -> impl Future<Output = Result<Option<ReviewItem>, Self::Err>> + Send;

    /// Close an open review item of the team and write its answer, all or
    /// nothing: two answers to one item never both write.
    fn resolve_review(
        &self,
        team: Uuid,
        id: Uuid,
        by: &str,
        answer: &ReviewAnswer,
    ) -> impl Future<Output = Result<Resolved, Self::Err>> + Send;
}

/// Feed writes into a team's CRM, each as one person with their own
/// permissions.
pub trait CrmFeedService: Send + Sync + 'static {
    /// A pipeline the person may change entries of, on their team: its name
    /// and the fields a feed could set.
    fn pipeline_facts(
        &self,
        origin: &FeedOrigin,
        pipeline: Uuid,
    ) -> impl Future<Output = Result<PipelineFacts, FeedError>> + Send;

    /// Find a person among the team's contacts or add them. Never merges or
    /// overwrites on an uncertain match: that opens a review item.
    fn upsert_contact(
        &self,
        origin: &FeedOrigin,
        request: UpsertContact,
    ) -> impl Future<Output = Result<ContactUpserted, FeedError>> + Send;

    /// Store the do-not-contact holds `request` asks for, and nothing else:
    /// on the addresses it brings and, when it names one contact for
    /// certain, on every address the team holds for them. Refused when
    /// there is nothing to hold. For callers that must record an opt-out
    /// even when they may not write anything else.
    fn hold_contact(
        &self,
        origin: &FeedOrigin,
        request: &UpsertContact,
    ) -> impl Future<Output = Result<(), FeedError>> + Send;

    /// Change the pipeline entry whose key field holds the key, or add it
    /// when the request names its record.
    fn upsert_entry(
        &self,
        origin: &FeedOrigin,
        request: UpsertEntry,
    ) -> impl Future<Output = Result<EntryUpserted, FeedError>> + Send;

    /// The person's own team, as the origin of what they do themselves.
    fn origin_for(
        &self,
        user: macro_user_id::user_id::MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<FeedOrigin, FeedError>> + Send;

    /// The team's open review items the person may see, each with a name
    /// for the contacts it might be.
    fn review_list(
        &self,
        origin: &FeedOrigin,
    ) -> impl Future<Output = Result<Vec<ReviewListed>, FeedError>> + Send;

    /// The team's open review items.
    fn reviews(
        &self,
        origin: &FeedOrigin,
    ) -> impl Future<Output = Result<Vec<ReviewItem>, FeedError>> + Send;

    /// A person's answer to an open review item.
    fn resolve_review(
        &self,
        origin: &FeedOrigin,
        id: Uuid,
        resolution: ReviewResolution,
    ) -> impl Future<Output = Result<(), FeedError>> + Send;
}
