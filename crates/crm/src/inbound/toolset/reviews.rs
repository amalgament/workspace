//! ListCrmReviews and ResolveCrmReview: what an app that runs on its own
//! could not decide about a contact or a pipeline entry, and a person's
//! answer to it. Thin adapters over [`CrmFeedService`], which decides what
//! the person may see and answer.

use std::sync::Arc;

use ai_toolset::{
    AsyncTool, AsyncToolCollection, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations,
    ToolCallError, ToolResult,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::feed::{CrmFeedService, FeedError, ReviewListed, ReviewResolution};

/// The feed service the review tools call.
pub struct CrmReviewToolContext<Feed> {
    /// Lists and answers review items as the requesting person.
    pub service: Arc<Feed>,
}

impl<Feed> Clone for CrmReviewToolContext<Feed> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
        }
    }
}

/// The review tools.
pub fn crm_review_toolset<Feed: CrmFeedService>() -> AsyncToolCollection<CrmReviewToolContext<Feed>>
{
    AsyncToolCollection::new()
        .add_tool::<ListCrmReviews, CrmReviewToolContext<Feed>>()
        .add_tool::<ResolveCrmReview, CrmReviewToolContext<Feed>>()
}

fn feed_error(error: FeedError) -> ToolCallError {
    let description = match &error {
        FeedError::Invalid(reason) | FeedError::Refused(reason) => reason.clone(),
        FeedError::Internal(_) => "The CRM review list failed.".to_owned(),
    };
    ToolCallError {
        description,
        internal_error: anyhow::anyhow!("{error}"),
    }
}

/// Why an item waits, in plain words.
fn why(reason: &str) -> &'static str {
    match reason {
        "new_phone_or_email_for_contact" => {
            "This is one known contact, and the app brought a phone or email they do not have yet."
        }
        "phone_matches_contact_with_other_email" => {
            "The phone is a contact's, and it came with an email that contact does not have."
        }
        "phone_shared_by_several_contacts" => "Several contacts share this phone.",
        "identifiers_match_different_contacts" => {
            "The email, phone or id point at different contacts."
        }
        "several_contacts_match" => "Several contacts match.",
        "no_contact_matches" => "Nobody matches, and the app may not add contacts.",
        "no_entry_holds_the_key" => {
            "No pipeline entry holds this key, and the app may not add one."
        }
        "several_entries_hold_the_key" => "Several pipeline entries hold this key.",
        _ => "The app could not decide this on its own.",
    }
}

/// List what waits for a person.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[schemars(
    title = "ListCrmReviews",
    description = "List the CRM items an app that runs on its own left for a person to decide: an incoming person who may be one of several contacts (or brought a phone or email a contact does not have yet), or a pipeline entry whose key matched several entries or none. Each item says why it waits, how old it is, which app left it, what came in (name, email, phone, ids) and the contacts it might be, by id and name. Nothing was merged or changed for these. Show them to the user and let the user decide each one; then use ResolveCrmReview. Use it when the user asks what needs review in the CRM, or about duplicates or unmatched leads."
)]
pub struct ListCrmReviews {}

/// One way the incoming person is known.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolReviewIdentifier {
    /// `email`, `phone` or `external`.
    pub kind: String,
    /// The outside system, for an outside id.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source: String,
    /// The address or id.
    pub value: String,
}

/// A contact an item might be.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolReviewContact {
    /// Pass as `contactId` to ResolveCrmReview.
    pub contact_id: Uuid,
    /// Their name, else their email or phone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// One item waiting for a person.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolReview {
    /// Pass as `reviewId` to ResolveCrmReview.
    pub review_id: Uuid,
    /// `contact` or `pipeline_entry`.
    pub kind: String,
    /// Why it waits, as a code.
    pub reason: String,
    /// Why it waits, in plain words.
    pub why: String,
    /// When it was left.
    pub created_at: DateTime<Utc>,
    /// How many hours ago that was.
    pub age_hours: i64,
    /// The app that left it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_app: Option<String>,
    /// The incoming person's name, when one came.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// How the incoming person is known.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub identifiers: Vec<ToolReviewIdentifier>,
    /// The contacts it might be.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub contacts: Vec<ToolReviewContact>,
    /// For a pipeline entry: the pipeline.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pipeline_id: Option<Uuid>,
    /// For a pipeline entry: the key field and the key that came in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// For a pipeline entry: the entries holding the key.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub entry_ids: Vec<Uuid>,
}

impl ToolReview {
    fn new(listed: ReviewListed, now: DateTime<Utc>) -> Self {
        let ReviewListed { item, contacts } = listed;
        let text = |name: &str| {
            item.incoming
                .get(name)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        let identifiers = item
            .incoming
            .get("identities")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|identity| {
                let part = |name: &str| Some(identity.get(name)?.as_str()?.to_owned());
                Some(ToolReviewIdentifier {
                    kind: part("kind")?,
                    source: part("source").unwrap_or_default(),
                    value: part("value")?,
                })
            })
            .collect();
        let entry = item.pipeline_id.is_some();
        Self {
            review_id: item.id,
            why: why(&item.reason).to_owned(),
            age_hours: (now - item.created_at).num_hours().max(0),
            from_app: item.source_name.clone(),
            name: text("name"),
            identifiers,
            contacts: contacts
                .into_iter()
                .map(|(contact_id, name)| ToolReviewContact { contact_id, name })
                .collect(),
            pipeline_id: item.pipeline_id,
            key: text("keyField")
                .zip(text("key"))
                .map(|(field, key)| format!("{field}: {key}")),
            entry_ids: if entry {
                item.candidates.clone()
            } else {
                Vec::new()
            },
            created_at: item.created_at,
            kind: item.kind,
            reason: item.reason,
        }
    }
}

/// What waits for a person.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListCrmReviewsResponse {
    /// The open items the user may see, oldest first.
    pub reviews: Vec<ToolReview>,
    /// What was found.
    pub summary: String,
}

impl ToolAnnotated for ListCrmReviews {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("List CRM reviews");
}

#[async_trait]
impl<Feed: CrmFeedService> AsyncTool<CrmReviewToolContext<Feed>> for ListCrmReviews {
    type Output = ListCrmReviewsResponse;

    #[tracing::instrument(skip_all, fields(user_id = ?request_context.user_id), err)]
    async fn call(
        &self,
        context: ServiceContext<CrmReviewToolContext<Feed>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        let origin = context
            .service
            .origin_for(request_context.user_id)
            .await
            .map_err(feed_error)?;
        let now = Utc::now();
        let reviews: Vec<ToolReview> = context
            .service
            .review_list(&origin)
            .await
            .map_err(feed_error)?
            .into_iter()
            .map(|listed| ToolReview::new(listed, now))
            .collect();
        let summary = match reviews.len() {
            0 => "Nothing in the CRM is waiting for review.".to_owned(),
            1 => "1 item is waiting for review.".to_owned(),
            count => format!("{count} items are waiting for review."),
        };
        Ok(ListCrmReviewsResponse { reviews, summary })
    }
}

/// What the user decided. Documented on the field that uses it: a doc
/// comment on a variant would turn the schema into `oneOf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[expect(
    missing_docs,
    reason = "variant docs would make the tool schema a oneOf"
)]
pub enum ToolReviewAction {
    UseContact,
    NewContact,
    Dismiss,
}

/// Answer one item.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ResolveCrmReview",
    description = "Record the user's decision on one CRM review item from ListCrmReviews. Only call it with a decision the user made for that item; never decide for them. use_contact: it is that existing contact, who then gains the incoming phone, email and ids they lacked (give contactId). new_contact: it is someone new, added as a new contact beside the others. dismiss: drop the item and change nothing. A pipeline entry's item can only be dismissed: the user fixes the pipeline and the app's next run goes through. This cannot be undone."
)]
pub struct ResolveCrmReview {
    /// The item.
    #[schemars(description = "The item's reviewId from ListCrmReviews.")]
    pub review_id: Uuid,
    /// The decision.
    #[schemars(
        description = "use_contact (with contactId), new_contact, or dismiss, as the user decided."
    )]
    pub action: ToolReviewAction,
    /// The contact, for use_contact.
    #[schemars(description = "For use_contact: the contactId of the contact the user chose.")]
    #[serde(default)]
    pub contact_id: Option<Uuid>,
}

/// The decision as recorded.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResolveCrmReviewResponse {
    /// The item, now closed.
    pub review_id: Uuid,
    /// What was done.
    pub summary: String,
}

impl ToolAnnotated for ResolveCrmReview {
    // Destructive: it attaches identifiers or adds a contact, and closes the
    // item for good.
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::destructive("Resolve CRM review");
}

#[async_trait]
impl<Feed: CrmFeedService> AsyncTool<CrmReviewToolContext<Feed>> for ResolveCrmReview {
    type Output = ResolveCrmReviewResponse;

    #[tracing::instrument(skip_all, fields(user_id = ?request_context.user_id), err)]
    async fn call(
        &self,
        context: ServiceContext<CrmReviewToolContext<Feed>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        let (resolution, summary) = match (self.action, self.contact_id) {
            (ToolReviewAction::UseContact, Some(contact_id)) => (
                ReviewResolution::UseContact { contact_id },
                "Attached what came in to that contact.",
            ),
            (ToolReviewAction::UseContact, None) => {
                return Err(ToolCallError {
                    description: "Give the contactId of the contact the user chose.".to_owned(),
                    internal_error: anyhow::anyhow!("use_contact without a contact"),
                });
            }
            (ToolReviewAction::NewContact, _) => {
                (ReviewResolution::NewContact, "Added a new contact.")
            }
            (ToolReviewAction::Dismiss, _) => {
                (ReviewResolution::Dismiss, "Dismissed; nothing changed.")
            }
        };
        let origin = context
            .service
            .origin_for(request_context.user_id)
            .await
            .map_err(feed_error)?;
        context
            .service
            .resolve_review(&origin, self.review_id, resolution)
            .await
            .map_err(feed_error)?;
        Ok(ResolveCrmReviewResponse {
            review_id: self.review_id,
            summary: summary.to_owned(),
        })
    }
}
