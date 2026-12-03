//! The query spec a caller stores and the result each run returns.

#[cfg(test)]
mod test;

use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;
use model_entity::EntityType;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Most property conditions one query may carry.
pub const MAX_PROPERTY_FILTERS: usize = 10;
/// Most values one property condition may match.
pub const MAX_MATCH_VALUES: usize = 50;
/// Most rows a list query may return.
pub const MAX_LIST_LIMIT: u8 = 50;
/// Longest "in the last N days" window.
pub const MAX_WITHIN_DAYS: u16 = 3650;

/// Who a query runs as. The query sees exactly what this person may open.
#[derive(Debug, Clone)]
pub struct Viewer {
    /// The viewing person.
    pub user_id: MacroUserIdStr<'static>,
    /// The team the query is scoped to, recorded in its dependencies.
    pub team_id: Option<Uuid>,
}

/// Which workspace records a query reads.
#[cfg_attr(feature = "json_schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecordSource {
    /// Tasks.
    Tasks,
    /// Documents that are not tasks.
    Documents,
    /// Projects.
    Projects,
    /// Rows of one database table.
    #[serde(rename_all = "camelCase")]
    DatabaseRows {
        /// The table.
        table_id: Uuid,
    },
}

/// A value a property condition matches.
#[cfg_attr(feature = "json_schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum PropertyMatch {
    /// A select option, by id.
    Option(Uuid),
    /// An entity reference, such as a person's user id.
    Entity(String),
}

/// Records whose property holds any of `values`.
#[cfg_attr(feature = "json_schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
// The properties API already names a schema `PropertyFilter`.
#[cfg_attr(feature = "schema", schema(as = QueryPropertyFilter))]
#[serde(rename_all = "camelCase")]
pub struct PropertyFilter {
    /// The property definition.
    pub property_id: Uuid,
    /// The values; a record matches when it holds any of them.
    pub values: Vec<PropertyMatch>,
}

/// Conditions every record a query reads must meet.
#[cfg_attr(feature = "json_schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct QueryFilters {
    /// Property conditions, all of which must hold.
    #[serde(default)]
    pub properties: Vec<PropertyFilter>,
    /// Only tasks assigned to the viewer.
    #[serde(default)]
    pub assigned_to_me: bool,
    /// Only records updated in the last this many days.
    #[serde(default)]
    pub updated_within_days: Option<u16>,
    /// Only records created in the last this many days.
    #[serde(default)]
    pub created_within_days: Option<u16>,
}

/// How a list query orders its rows, newest first.
#[cfg_attr(feature = "json_schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ListSort {
    /// Most recently updated first.
    #[default]
    RecentlyUpdated,
    /// Most recently created first.
    RecentlyCreated,
}

/// What a query computes over its records.
#[cfg_attr(feature = "json_schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QueryKind {
    /// How many records match.
    Count,
    /// How many records hold each value of a property.
    #[serde(rename_all = "camelCase")]
    GroupCount {
        /// The property to group by.
        property_id: Uuid,
    },
    /// The first records, in order.
    #[serde(rename_all = "camelCase")]
    List {
        /// How many rows, 1 to [`MAX_LIST_LIMIT`].
        limit: u8,
        /// The order.
        #[serde(default)]
        sort: ListSort,
    },
    /// The sum of a number property over the records.
    #[serde(rename_all = "camelCase")]
    Sum {
        /// The number property.
        property_id: Uuid,
    },
}

/// A stored question: what to read, which records, and what to compute.
#[cfg_attr(feature = "json_schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct QuerySpec {
    /// The records read.
    pub source: RecordSource,
    /// Conditions on them.
    #[serde(default)]
    pub filters: QueryFilters,
    /// What is computed.
    pub query: QueryKind,
}

impl QuerySpec {
    /// Refuse a spec the query layer cannot answer as asked, before it is
    /// stored or run.
    pub fn validate(&self) -> Result<(), QueryError> {
        super::filter::validate(self)
    }
}

/// One record behind a result, enough to link to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RecordRef {
    /// The record's kind, as the workspace opens it.
    pub entity_type: EntityType,
    /// The record's id.
    pub id: Uuid,
    /// The record's display name.
    pub title: String,
    /// The database a row belongs to, which opens it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database_id: Option<Uuid>,
}

/// One row of a list result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ListedRecord {
    /// The record.
    pub record: RecordRef,
    /// When it was created.
    pub created_at: DateTime<Utc>,
    /// When it was last updated.
    pub updated_at: DateTime<Utc>,
}

/// How many records hold one value of the grouped property.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct GroupCount {
    /// The value: an option id, an entity id, or text. `None` gathers
    /// records with no value.
    pub key: Option<String>,
    /// How many records hold it.
    pub count: u64,
    /// The first records holding it, capped at [`RECORDS_PER_GROUP`].
    pub records: Vec<RecordRef>,
}

/// Most records a group keeps for tracing.
pub const RECORDS_PER_GROUP: usize = 20;
/// Most records a result keeps for tracing.
pub const RECORDS_PER_RESULT: usize = 50;

/// The computed answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QueryValue {
    /// A count or a sum.
    Number {
        /// The number.
        value: f64,
    },
    /// Counts per value, largest first.
    Groups {
        /// The groups.
        groups: Vec<GroupCount>,
    },
    /// The listed rows, in order.
    Rows {
        /// The rows.
        rows: Vec<ListedRecord>,
    },
}

/// What a query reads, so a change to any of it can be matched to the query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct QueryDependencies {
    /// The record kinds read.
    pub entity_types: Vec<EntityType>,
    /// The team the query is scoped to.
    pub team_id: Option<Uuid>,
    /// Every property the query filters, groups or sums on, sorted.
    pub property_ids: Vec<Uuid>,
    /// The database tables read.
    pub table_ids: Vec<Uuid>,
}

/// One run of a query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct QueryResult {
    /// The answer.
    pub value: QueryValue,
    /// When the records were read; the answer is at least this fresh.
    pub as_of: DateTime<Utc>,
    /// The records behind the answer, capped at [`RECORDS_PER_RESULT`].
    pub records: Vec<RecordRef>,
    /// How many records contributed.
    pub total_records: u64,
    /// False when more records matched than one run reads; the answer then
    /// covers only the most recently updated ones.
    pub complete: bool,
    /// What the query reads.
    pub dependencies: QueryDependencies,
}

/// Why a query could not run.
#[derive(Debug, thiserror::Error)]
pub enum QueryError {
    /// The spec asks for something the query layer does not support.
    #[error("invalid query: {0}")]
    Invalid(String),
    /// The workspace listing failed.
    #[error("the workspace listing failed: {0:?}")]
    Listing(rootcause::Report),
}
