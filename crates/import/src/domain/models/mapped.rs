//! Imports from any connected app through an approved field mapping.
//!
//! The AI reads a sample of the app's records once and proposes a
//! [`Mapping`] into native types; the person approves it on a review card;
//! a deterministic copier then pages through every record, transforms it
//! with the mapping and writes it, recording each in the import ledger under
//! [`ledger_source`]. No model sees records after the proposal.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Records read per resource for the proposal.
pub const SAMPLE_SIZE: u32 = 20;

/// Records asked for per page while copying.
pub const PAGE_SIZE: u32 = 100;

/// The most records copied from one resource; past it the copy stops with
/// a warning.
pub const MAX_RECORDS_PER_RESOURCE: u64 = 200_000;

/// The most Composio calls imports through a mapping make for one
/// connection in a UTC day, proposals included; past it the copy stops and
/// a later run continues where it stopped.
pub const DAILY_IMPORT_CALLS: u64 = 20_000;

/// The most resources one proposal samples.
pub const MAX_RESOURCES: usize = 8;

/// The ledger kind of every mapped record.
pub const MAPPED_RECORD_KIND: &str = "mapped_record";

/// The ledger initiator of every mapped record.
pub const MAPPING_INITIATOR: &str = "mapping";

/// The ledger source an app's records are recorded under.
pub fn ledger_source(toolkit: &str) -> String {
    format!("composio:{toolkit}")
}

/// Whether `toolkit` may name an app in the ledger and in a path.
pub fn is_toolkit_slug(toolkit: &str) -> bool {
    (1..=64).contains(&toolkit.len())
        && toolkit
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
}

/// The native type a resource's records become.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MappedTarget {
    /// A CRM company, matched by domain.
    Company,
    /// A CRM contact, matched by email.
    Contact,
    /// A deal in a pipeline the import creates.
    Deal,
    /// A task.
    Task,
    /// A project.
    Project,
    /// A document.
    Document,
    /// A calendar event, as a row of an "Events" table.
    CalendarEvent,
    /// A file's metadata and link, as a row of a "Files" table.
    File,
    /// A row of a workspace database table with typed columns.
    Table,
}

/// The type a mapped field is read as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FieldType {
    /// Plain text.
    Text,
    /// Markdown text.
    Markdown,
    /// A number.
    Number,
    /// A date or date-time.
    Date,
    /// A checkbox.
    Boolean,
    /// An http or https link.
    Url,
    /// An email address.
    Email,
}

/// One source field copied into one native field or column.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FieldMapping {
    /// The field's path in a source record, dot separated (`properties.email`).
    pub source: String,
    /// The native field, or for a table the column name.
    pub target: String,
    /// How the value is read.
    #[serde(rename = "type")]
    pub field_type: FieldType,
}

/// A record's link to its parent record in another mapped resource.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParentLink {
    /// The path of the source field holding the parent record's key.
    pub field: String,
    /// The parent resource's tool.
    pub tool: String,
}

/// How one resource's records become native objects.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceMapping {
    /// The Composio tool that lists the resource.
    pub tool: String,
    /// What the records are, in the person's words ("Customers").
    pub label: String,
    /// What they become.
    pub target: MappedTarget,
    /// The path of the field that identifies a record.
    pub key: String,
    /// Fields copied.
    pub fields: Vec<FieldMapping>,
    /// The record's parent in another resource, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ParentLink>,
    /// For a table target, the table's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_name: Option<String>,
}

/// The whole proposed mapping: the resources to copy, in no order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Mapping {
    /// Each resource copied. Resources left out are not imported.
    pub resources: Vec<ResourceMapping>,
}

/// How a resource's tool is paged, detected from its schema and its sample.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Paging {
    /// The argument giving the page size, when the tool takes one.
    #[serde(default)]
    pub size_param: Option<String>,
    /// How the next page is asked for.
    pub next: NextPage,
    /// Where the records sit in the tool's answer.
    pub records_path: Vec<String>,
    /// The arguments that read the first page while copying.
    pub first_page: serde_json::Value,
}

/// How a tool is asked for its next page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NextPage {
    /// Pass the cursor found at `path` in the answer as `param`.
    #[serde(rename_all = "camelCase")]
    Cursor {
        /// The argument taking the cursor.
        param: String,
        /// Where the answer carries the next cursor.
        path: Vec<String>,
    },
    /// Pass a page number, from 1.
    #[serde(rename_all = "camelCase")]
    PageNumber {
        /// The argument taking the page number.
        param: String,
    },
    /// Pass how many records were already read.
    #[serde(rename_all = "camelCase")]
    Offset {
        /// The argument taking the offset.
        param: String,
    },
    /// The tool answers everything at once.
    Single,
}

/// The approved plan: the mapping, and each mapped resource's paging.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MappedPlan {
    /// The validated mapping.
    pub mapping: Mapping,
    /// Paging by tool.
    pub paging: std::collections::BTreeMap<String, Paging>,
}

/// What copying one resource is expected to take.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResourceEstimate {
    /// The resource's tool.
    pub tool: String,
    /// Records read in the sample.
    pub sampled: u32,
    /// Records expected: the app's total when it reports one, else what the
    /// sample shows.
    pub records: u64,
    /// Whether `records` is only a floor: the app has more pages and reports
    /// no total.
    pub at_least: bool,
    /// Composio calls expected to read them.
    pub calls: u64,
    /// Whether the resource is over the per-resource cap and will stop there.
    pub capped: bool,
}

/// Where a mapped import is.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    JsonSchema,
    ToSchema,
    strum::AsRefStr,
    strum::EnumString,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum MappedRunStatus {
    /// Proposed; waiting for the person to approve it.
    Proposed,
    /// Approved and copying.
    Copying,
    /// Every resource was read to its end (or its cap).
    Completed,
    /// The copy stopped on an error it cannot get past.
    Failed,
    /// Dismissed or cancelled; what was copied stays.
    Dismissed,
}

/// The copier's progress on one resource.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResourceProgress {
    /// The resource's tool.
    pub tool: String,
    /// The arguments that read the next page, once the first is read.
    #[serde(default)]
    pub next: Option<serde_json::Value>,
    /// Pages read.
    pub pages: u32,
    /// Records read so far, written or not.
    pub read: u64,
    /// Records written in this run.
    pub copied: u64,
    /// Records already in the ledger, so skipped.
    pub skipped: u64,
    /// Records that could not be written; a re-run retries them.
    pub failed: u64,
    /// Records an earlier copy was writing when it stopped: they may exist,
    /// so they are not written again; check them in the workspace.
    #[serde(default)]
    pub unconfirmed: u64,
    /// Composio calls made.
    pub calls: u64,
    /// Whether the resource was read to its end.
    pub done: bool,
    /// Whether the copy stopped at the per-resource cap.
    pub capped: bool,
    /// The database, table and title column a table target writes into.
    #[serde(default)]
    pub table: Option<TableContainer>,
    /// The pipeline deals are added to.
    #[serde(default)]
    pub pipeline: Option<Uuid>,
    /// The first few reasons records failed.
    #[serde(default)]
    pub errors: Vec<String>,
}

/// A database table the copier writes rows into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TableContainer {
    /// The database.
    pub database_id: Uuid,
    /// Its table.
    pub table_id: Uuid,
    /// The table's title column.
    pub title_column: Uuid,
}

/// One mapped import run as stored.
#[derive(Debug, Clone, PartialEq)]
pub struct MappedRun {
    /// Its id, which the review draft names.
    pub id: Uuid,
    /// Whose import it is.
    pub user_id: String,
    /// The app's Composio toolkit.
    pub toolkit: String,
    /// Where it is.
    pub status: MappedRunStatus,
    /// The approved (or proposed) plan.
    pub plan: MappedPlan,
    /// What it is expected to take.
    pub estimate: Vec<ResourceEstimate>,
    /// The copier's progress per resource.
    pub progress: Vec<ResourceProgress>,
    /// The review presenting it, once presented.
    pub review_id: Option<Uuid>,
    /// The folder documents are written into, once made.
    pub root_folder_id: Option<Uuid>,
    /// Why it failed, when it did.
    pub error: Option<String>,
    /// When it last changed.
    pub updated_at: DateTime<Utc>,
}

/// A mapped import as the review card and the agent read it.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MappedImportReport {
    /// The run's id.
    pub id: Uuid,
    /// The app's Composio toolkit.
    pub toolkit: String,
    /// Where it is.
    pub status: MappedRunStatus,
    /// The mapping the person approves (or approved).
    pub mapping: Mapping,
    /// What it is expected to take, per resource.
    pub estimate: Vec<ResourceEstimate>,
    /// Records expected in all, and whether that is only a floor.
    pub total_records: u64,
    /// Whether `total_records` is only a floor.
    pub at_least: bool,
    /// Composio calls expected in all.
    pub total_calls: u64,
    /// Progress per resource, once copying.
    pub progress: Vec<ResourceProgress>,
    /// The review presenting it.
    pub review_id: Option<Uuid>,
    /// Where documents went.
    pub root_folder_id: Option<Uuid>,
    /// Why it failed.
    pub error: Option<String>,
}

impl From<MappedRun> for MappedImportReport {
    fn from(run: MappedRun) -> Self {
        let total_records = run.estimate.iter().map(|resource| resource.records).sum();
        let at_least = run.estimate.iter().any(|resource| resource.at_least);
        let total_calls = run.estimate.iter().map(|resource| resource.calls).sum();
        Self {
            id: run.id,
            toolkit: run.toolkit,
            status: run.status,
            mapping: run.plan.mapping,
            estimate: run.estimate,
            total_records,
            at_least,
            total_calls,
            progress: run.progress,
            review_id: run.review_id,
            root_folder_id: run.root_folder_id,
            error: run.error,
        }
    }
}
