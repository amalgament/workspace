//! What a feed sends and what it is told.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Most outside ids one contact upsert carries.
pub const MAX_EXTERNAL_IDS: usize = 10;
/// Longest outside id, in characters.
pub const MAX_EXTERNAL_ID_CHARS: usize = 200;
/// Most fields one entry upsert sets.
pub const MAX_ENTRY_FIELDS: usize = 50;
/// Most stages one stage rule names.
pub const MAX_RULE_STAGES: usize = 50;
/// Longest value of one field, in characters.
pub const MAX_FIELD_CHARS: usize = 2_000;
/// Longest text an appended-to field may grow to, in characters.
pub const MAX_APPENDED_CHARS: usize = 20_000;
/// Longest idempotency key, in characters.
pub const MAX_IDEMPOTENCY_KEY_CHARS: usize = 200;
/// Most review items a team may have open; past it, nothing more is left
/// for a person until some are answered.
pub const MAX_OPEN_REVIEWS: i64 = 500;
/// Most values one field takes.
pub const MAX_FIELD_VALUES: usize = 50;
/// Most open review items one list answers.
pub const MAX_LISTED_REVIEWS: i64 = 200;

/// How a contact is known.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, strum::AsRefStr, strum::EnumString,
)]
#[strum(serialize_all = "snake_case")]
pub enum IdentityKind {
    /// An outside system's own id for the person; the strongest.
    External,
    /// A lowercased email address.
    Email,
    /// A phone in E.164; several people may share one.
    Phone,
}

/// One normalized way a contact is known.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Identity {
    /// What it is.
    pub kind: IdentityKind,
    /// The outside system's slug for an outside id; empty otherwise.
    pub source: String,
    /// The email, the E.164 phone, or the outside id as given.
    pub value: String,
}

/// An outside system's id for a person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalId {
    /// The system, a slug the feed chooses: lower-case letters, digits, `_`
    /// and `-`, at most 64. One system may use several (a loan id and a loan
    /// guid are two sources).
    pub source: String,
    /// The id there, as opaque text.
    pub id: String,
}

/// One outside id, or several.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum ExternalIds {
    /// One.
    One(ExternalId),
    /// Several.
    Many(Vec<ExternalId>),
}

impl Default for ExternalIds {
    fn default() -> Self {
        Self::Many(Vec::new())
    }
}

impl ExternalIds {
    /// Each id.
    pub fn list(&self) -> &[ExternalId] {
        match self {
            Self::One(one) => std::slice::from_ref(one),
            Self::Many(many) => many,
        }
    }
}

/// Do-not-contact as the incoming data states it. `true` holds the person
/// back on a channel; `false` never lifts a hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum DoNotContact {
    /// Every channel the given email and phone reach.
    All(bool),
    /// Channel by channel.
    #[serde(rename_all = "camelCase")]
    Channels {
        /// Email.
        #[serde(default)]
        email: Option<bool>,
        /// Text messages.
        #[serde(default)]
        sms: Option<bool>,
        /// Phone calls.
        #[serde(default)]
        call: Option<bool>,
        /// WhatsApp.
        #[serde(default)]
        whatsapp: Option<bool>,
    },
}

/// A person to find or add.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertContact {
    /// Their email address.
    #[serde(default)]
    pub email: Option<String>,
    /// Their phone, in any common spelling.
    #[serde(default)]
    pub phone: Option<String>,
    /// The outside system's ids for them.
    #[serde(default)]
    pub external: ExternalIds,
    /// Their name; fills an empty name, never replaces one.
    #[serde(default)]
    pub name: Option<String>,
    /// The country a phone without a country code is read in; `US` when
    /// omitted.
    #[serde(default)]
    pub default_region: Option<String>,
    /// Do-not-contact from the incoming data.
    #[serde(default)]
    pub do_not_contact: Option<DoNotContact>,
    /// Whether to add the person when nobody matches; yes when omitted.
    #[serde(default)]
    pub create: Option<bool>,
}

/// What happened to a contact upsert.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, strum::AsRefStr)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum ContactOutcome {
    /// A new contact.
    Created,
    /// An existing contact, found for certain.
    Matched,
    /// Left for a person; nothing was merged or overwritten.
    Review,
}

/// A contact upsert's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactUpserted {
    /// What happened.
    pub outcome: ContactOutcome,
    /// The contact, when created or matched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contact_id: Option<Uuid>,
    /// The review item, when left for a person.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_id: Option<Uuid>,
    /// Why it was left for a person.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
}

/// What to do when a stage would move backward.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnBackward {
    /// Leave the stage, write the other fields, and say so.
    #[default]
    Skip,
    /// Refuse the whole call; nothing is written.
    Refuse,
}

/// Forward-only stages for one call.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageRule {
    /// The stages from first to last. A move to an earlier one is backward.
    pub order: Vec<String>,
    /// Stages an entry never leaves.
    #[serde(default)]
    pub terminal: Vec<String>,
    /// Stages an entry may enter from any stage that is not terminal,
    /// wherever they sit (a withdrawal, a denial).
    #[serde(default)]
    pub any_time: Vec<String>,
    /// What a backward move does.
    #[serde(default)]
    pub on_backward: OnBackward,
}

/// What became of the stage in an entry upsert.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageMove {
    /// Written.
    Moved,
    /// Already there.
    Unchanged,
    /// Left as it was: the move was backward.
    SkippedBackward,
    /// Left as it was: the entry is in a terminal stage.
    KeptTerminal,
}

/// The record a new entry tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewEntryRecord {
    /// The CRM company or contact id, as the pipeline tracks.
    pub record_id: Uuid,
}

/// A pipeline entry to change, found by one key field.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertEntry {
    /// The pipeline.
    pub pipeline_id: Uuid,
    /// The text or number field whose value names the entry.
    pub key_field: String,
    /// Fields by name. A missing, null or empty value is left alone: this
    /// never empties a field.
    pub fields: BTreeMap<String, serde_json::Value>,
    /// Add the entry for this record when no entry holds the key. Without
    /// it, a missing entry is left for a person.
    #[serde(default)]
    pub create: Option<NewEntryRecord>,
    /// Forward-only stages.
    #[serde(default)]
    pub stages: Option<StageRule>,
    /// Only an entry in one of these stages counts as the match. An entry
    /// holding the key in any other stage is left as it is, as if it did
    /// not hold the key.
    #[serde(default)]
    pub match_stages: Vec<String>,
    /// Fields written to an existing entry only while they are empty there.
    #[serde(default)]
    pub fill_if_empty: Vec<String>,
    /// Fields written when the entry is added and never after.
    #[serde(default)]
    pub create_only: Vec<String>,
    /// Text fields whose value is added on a new line after what the entry
    /// already holds, never in place of it.
    #[serde(default)]
    pub append: Vec<String>,
    /// Names this submission. The same key for the same pipeline within
    /// seven days answers what the first one was told and writes nothing.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// The only columns the caller may set, by id, when it is held to a
    /// list a person approved. Never read from the request.
    #[serde(skip)]
    pub allowed_fields: Option<Vec<Uuid>>,
}

/// What happened to an entry upsert.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::AsRefStr)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum EntryOutcome {
    /// A new entry.
    Created,
    /// The one entry holding the key.
    Updated,
    /// Left for a person; nothing was written.
    Review,
}

/// An entry upsert's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryUpserted {
    /// What happened.
    pub outcome: EntryOutcome,
    /// The entry, when created or updated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<Uuid>,
    /// The review item, when left for a person.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_id: Option<Uuid>,
    /// Why it was left for a person.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    /// What became of the stage, when the call set one under a stage rule.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<StageMove>,
    /// The fields written.
    pub written: Vec<String>,
    /// Whether this answers an earlier call with the same idempotency key;
    /// nothing was written this time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub repeated: bool,
}

/// A pipeline as a feed's manifest names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineFacts {
    /// Its name.
    pub name: String,
    /// The fields a feed could set: each column's id and its name now.
    pub fields: Vec<(Uuid, String)>,
}

/// Who a feed write acts for, and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedOrigin {
    /// The person; their permissions decide everything.
    pub user: MacroUserIdStr<'static>,
    /// The only team the write may reach. Refused unless it is the
    /// person's own team.
    pub team: Uuid,
    /// The program, when one is writing.
    pub worker_id: Option<Uuid>,
    /// Its name, kept with a review item so a person sees where it came
    /// from.
    pub source: Option<String>,
    /// Its run.
    pub run_id: Option<Uuid>,
}

/// What a review item is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::AsRefStr, strum::EnumString)]
#[strum(serialize_all = "snake_case")]
pub enum ReviewKind {
    /// A person who may be one of several contacts, or none.
    Contact,
    /// A pipeline entry whose key names several entries, or none.
    PipelineEntry,
}

/// Something a feed left for a person.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewItem {
    /// The item.
    pub id: Uuid,
    /// `contact` or `pipeline_entry`.
    pub kind: String,
    /// Why it was left.
    pub reason: String,
    /// The pipeline, for an entry.
    pub pipeline_id: Option<Uuid>,
    /// What came in.
    pub incoming: serde_json::Value,
    /// The contacts or entries it might be.
    pub candidates: Vec<Uuid>,
    /// `open`, `resolved` or `dismissed`.
    pub status: String,
    /// When it was left.
    pub created_at: DateTime<Utc>,
    /// The name of the app whose run left it.
    pub source_name: Option<String>,
}

/// A review item as a person reads it: with a name for each contact it
/// might be.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewListed {
    /// The item.
    #[serde(flatten)]
    pub item: ReviewItem,
    /// Each candidate contact: its id, and its name, email or phone.
    pub contacts: Vec<(Uuid, Option<String>)>,
}

/// A person's answer to a review item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ReviewResolution {
    /// It is this contact: attach what came in to them.
    #[serde(rename_all = "camelCase")]
    UseContact {
        /// One of the team's contacts.
        contact_id: Uuid,
    },
    /// It is someone new: add them.
    NewContact,
    /// Drop it; nothing changes.
    Dismiss,
}

/// Why a feed write did not happen.
#[derive(Debug, thiserror::Error)]
pub enum FeedError {
    /// The request is malformed; the text says what to change.
    #[error("{0}")]
    Invalid(String),
    /// A rule refused it; the text is safe to show.
    #[error("{0}")]
    Refused(String),
    /// Something else failed.
    #[error("internal error: {0:?}")]
    Internal(rootcause::Report),
}
