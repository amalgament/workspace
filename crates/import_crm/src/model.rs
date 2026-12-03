//! A source-neutral snapshot of a CRM, retained in the import ledger so a
//! write never reads the provider again.

use async_trait::async_trait;
use import_tracker::domain::model::TrackerError;
use macro_user_id::user_id::MacroUserIdStr;
use serde::{Deserialize, Serialize};

pub use import_tracker::domain::model::ObjectId;

/// A CRM user who can own records. Email may be hidden by the provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Owner {
    /// Stable provider identity.
    pub id: ObjectId,
    /// Display name.
    pub name: String,
    /// Visible email address, matched only against the Macro team.
    pub email: Option<String>,
}

/// A value the Macro CRM has no column for: a provider's custom field, or a
/// standard one Macro does not model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Property {
    /// The field's label in the provider.
    pub label: String,
    /// Its value as text.
    pub value: String,
}

/// An organization the CRM tracks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Company {
    /// Stable provider identity.
    pub id: ObjectId,
    /// Display name.
    pub name: String,
    /// Its domain or website as the provider holds it.
    pub domain: Option<String>,
    /// Owning CRM user.
    pub owner: Option<ObjectId>,
    /// The record in the provider's app.
    pub url: Option<String>,
    /// Other non-empty fields.
    pub properties: Vec<Property>,
}

/// A person the CRM tracks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Contact {
    /// Stable provider identity.
    pub id: ObjectId,
    /// Display name.
    pub name: Option<String>,
    /// Primary email address.
    pub email: Option<String>,
    /// Companies the person belongs to, primary first.
    pub companies: Vec<ObjectId>,
    /// Owning CRM user.
    pub owner: Option<ObjectId>,
    /// The record in the provider's app.
    pub url: Option<String>,
    /// Other non-empty fields.
    pub properties: Vec<Property>,
    /// Where the CRM says the person may or may not be contacted, for a
    /// CRM that keeps it (GoHighLevel); `None` where it does not, and the
    /// person is then never held by the import.
    #[serde(default)]
    pub do_not_contact: Option<DoNotContact>,
}

/// A way of reaching a person that do-not-contact is kept for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactChannel {
    /// Email.
    Email,
    /// Text messages.
    Sms,
    /// Phone calls.
    Call,
    /// WhatsApp.
    Whatsapp,
}

impl ContactChannel {
    /// Every channel.
    pub const ALL: [ContactChannel; 4] = [
        ContactChannel::Email,
        ContactChannel::Sms,
        ContactChannel::Call,
        ContactChannel::Whatsapp,
    ];
}

/// Whether the CRM says a person may be contacted on a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactPermission {
    /// Do not contact.
    Blocked,
    /// The CRM says contacting is allowed.
    Allowed,
    /// The CRM did not say; treated as do not contact.
    Unknown,
}

/// A person's do-not-contact state as the CRM holds it, with every address
/// it knows them by, so any address can be checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoNotContact {
    /// Every email address the CRM holds, as the CRM spells them.
    pub emails: Vec<String>,
    /// Every phone number the CRM holds, as the CRM spells them.
    pub phones: Vec<String>,
    /// Each channel's state; a channel missing here is unknown.
    pub channels: Vec<(ContactChannel, ContactPermission)>,
}

impl DoNotContact {
    /// The state on `channel`: unknown when the CRM did not say.
    pub fn on(&self, channel: ContactChannel) -> ContactPermission {
        self.channels
            .iter()
            .find(|(each, _)| *each == channel)
            .map_or(ContactPermission::Unknown, |(_, state)| *state)
    }
}

/// One step of a pipeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stage {
    /// Stable provider identity.
    pub id: ObjectId,
    /// Display name.
    pub name: String,
}

/// A sales pipeline: stages in their order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pipeline {
    /// Stable provider identity.
    pub id: ObjectId,
    /// Display name.
    pub name: String,
    /// Stages in order.
    pub stages: Vec<Stage>,
}

/// An opportunity moving through a pipeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Deal {
    /// Stable provider identity.
    pub id: ObjectId,
    /// Display name.
    pub name: String,
    /// Its pipeline.
    pub pipeline: Option<ObjectId>,
    /// Its stage in that pipeline.
    pub stage: Option<ObjectId>,
    /// Value in `currency`.
    pub amount: Option<f64>,
    /// ISO currency code.
    pub currency: Option<String>,
    /// Expected or actual close date, ISO 8601.
    pub close_date: Option<String>,
    /// Open, won or lost, as the provider names it.
    pub status: Option<String>,
    /// Owning CRM user.
    pub owner: Option<ObjectId>,
    /// Associated companies, primary first.
    pub companies: Vec<ObjectId>,
    /// Associated people.
    pub contacts: Vec<ObjectId>,
    /// The record in the provider's app.
    pub url: Option<String>,
    /// Other non-empty fields.
    pub properties: Vec<Property>,
}

/// Every readable record of one CRM.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// The provider account the records belong to, as the provider names
    /// it: the HubSpot portal, Pipedrive company, Attio workspace,
    /// Salesforce org, Close organization or GoHighLevel location. Record
    /// ids are unique only
    /// within it, so the import scopes every record's key by it.
    pub account: String,
    /// Users who own records.
    pub owners: Vec<Owner>,
    /// Organizations.
    pub companies: Vec<Company>,
    /// People.
    pub contacts: Vec<Contact>,
    /// Deal pipelines.
    pub pipelines: Vec<Pipeline>,
    /// Deals.
    pub deals: Vec<Deal>,
    /// Records or optional features left out, with an explanation.
    pub warnings: Vec<String>,
}

impl Snapshot {
    /// `account` read from the provider, refusing an empty one: without it
    /// two accounts' records could share import keys.
    pub fn account_id(provider: &str, account: Option<String>) -> Result<String, CrmError> {
        account
            .map(|account| account.trim().to_owned())
            .filter(|account| !account.is_empty())
            .ok_or_else(|| CrmError::Decode(format!("{provider} did not name its account")))
    }

    /// Records read so far, for progress: companies, contacts and deals.
    pub fn records(&self) -> usize {
        self.companies.len() + self.contacts.len() + self.deals.len()
    }
}

/// Source API and transport errors.
#[derive(Debug, thiserror::Error)]
pub enum CrmError {
    /// The connection is disabled or missing.
    #[error("The CRM is not connected")]
    NotConnected,
    /// The source denied access.
    #[error("The CRM denied access ({0})")]
    Forbidden(u16),
    /// A malformed response or stalled cursor.
    #[error("Invalid CRM response: {0}")]
    Decode(String),
    /// The source rejected the fixed read request.
    #[error("CRM request failed ({status}): {message}")]
    Upstream {
        /// HTTP status.
        status: u16,
        /// Bounded provider explanation.
        message: String,
    },
    /// Connected-app proxy or connection store error.
    #[error("CRM transport failed: {0}")]
    Transport(String),
    /// The read stopped on purpose (a rate limit it must not wait out); the
    /// text says why and what to do next.
    #[error("{0}")]
    Stopped(String),
}

impl From<TrackerError> for CrmError {
    fn from(error: TrackerError) -> Self {
        match error {
            TrackerError::NotConnected => Self::NotConnected,
            TrackerError::Forbidden(status) => Self::Forbidden(status),
            TrackerError::Decode(message) => Self::Decode(message),
            TrackerError::Upstream { status, message } => Self::Upstream { status, message },
            TrackerError::Transport(report) => Self::Transport(causes(&report)),
        }
    }
}

/// A transport report's causes, outermost first, as one line: every
/// context's own text (an `anyhow` error with its whole chain), so the
/// cause a provider or Composio gave reaches the person, and none of the
/// source locations a report's `Display` adds.
fn causes(report: &rootcause::Report) -> String {
    report
        .iter_reports()
        .map(
            |cause| match cause.downcast_current_context::<anyhow::Error>() {
                Some(error) => format!("{error:#}"),
                None => cause.format_current_context().to_string(),
            },
        )
        .collect::<Vec<_>>()
        .join(": ")
}

/// What one read may copy, chosen by the person for this import (never per
/// deployment: one organization's choices must not apply to another's).
/// The default copies the least: no custom fields, no notes or tasks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadOptions {
    /// Custom field keys or ids whose values are copied; empty copies none.
    #[serde(default)]
    pub custom_fields: Vec<String>,
    /// Whether contacts' notes and tasks are read and copied.
    #[serde(default)]
    pub notes_and_tasks: bool,
}

/// How many of something a preview found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Count {
    /// How many were found.
    pub found: usize,
    /// Whether more exist than were counted (the provider gave no total).
    pub more: bool,
}

/// A custom field a preview found: its name, never a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PreviewField {
    /// The key or id [`ReadOptions::custom_fields`] names it by.
    pub key: String,
    /// What it is called in the CRM.
    pub name: String,
}

/// What a CRM holds, counted without copying anything: what a person sees
/// before choosing what an import copies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct CrmPreview {
    /// Contacts.
    pub contacts: Count,
    /// Deals or opportunities.
    pub deals: Count,
    /// Pipelines.
    pub pipelines: usize,
    /// Custom fields the person may choose to copy.
    pub custom_fields: Vec<PreviewField>,
    /// Whether notes and tasks can be copied from this CRM.
    pub notes_and_tasks: bool,
}

/// Read a user's CRM. Object-safe so the import engine hosts every CRM
/// without a type parameter per provider.
#[async_trait]
pub trait CrmConnections: Send + Sync + 'static {
    /// Every record through the user's enabled grant that `options` allow,
    /// reporting how many records and pipelines it has found.
    async fn snapshot(
        &self,
        user: &MacroUserIdStr<'static>,
        options: &ReadOptions,
        progress: &(dyn Fn(usize, usize) + Send + Sync),
    ) -> Result<Snapshot, CrmError>;

    /// What the CRM holds, counted cheaply and copying nothing; `None` for
    /// a CRM with nothing to choose before importing.
    async fn preview(
        &self,
        _user: &MacroUserIdStr<'static>,
    ) -> Result<Option<CrmPreview>, CrmError> {
        Ok(None)
    }
}

#[cfg(test)]
mod test;
