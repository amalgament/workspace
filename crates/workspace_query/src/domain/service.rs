//! The query service over Soup's access-checked listing.

#[cfg(test)]
mod test;

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use email::domain::models::PreviewView;
use item_filters::ast::EntityFilterAst;
use model_entity::EntityType;
use models_pagination::{Base64Str, CursorWithValAndFilter, SimpleSortMethod, TypeEraseCursor};
use models_properties::service::property_value::PropertyValue;
use models_soup::SoupProperty;
use models_soup::document::SoupDocumentSubType;
use models_soup::item::SoupItem;
use soup::domain::models::{
    SoupPropertiesField, SoupQuery, SoupRequest, SoupSortDirection, SoupType,
};
use soup::domain::ports::SoupService;
use uuid::Uuid;

use super::filter::{DateWindow, soup_filter, validate};
use super::models::{
    GroupCount, ListSort, ListedRecord, QueryDependencies, QueryError, QueryKind, QueryResult,
    QuerySpec, QueryValue, RECORDS_PER_GROUP, RECORDS_PER_RESULT, RecordRef, RecordSource, Viewer,
};
use super::ports::WorkspaceQueryService;

/// Records one Soup page holds.
const PAGE_SIZE: u16 = 500;
/// Most records one run reads; beyond it the result says it is incomplete.
pub const SCAN_LIMIT: usize = 5_000;

/// Runs queries through a [`SoupService`], the workspace's access-checked
/// listing.
#[derive(Debug, Clone)]
pub struct WorkspaceQueryImpl<Soup> {
    soup: Soup,
}

impl<Soup: SoupService> WorkspaceQueryImpl<Soup> {
    /// The query service over `soup`.
    pub fn new(soup: Soup) -> Self {
        Self { soup }
    }
}

/// One record as the query reads it.
struct Record {
    reference: RecordRef,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    properties: Vec<SoupProperty>,
}

/// The record behind a Soup item of the source's kind. Soup returns only the
/// source's kind; anything else is refused rather than counted.
fn record(
    source: &RecordSource,
    item: SoupItem<SoupPropertiesField>,
) -> Result<Record, QueryError> {
    match (source, item) {
        (RecordSource::Tasks, SoupItem::Document(document))
            if matches!(document.sub_type, Some(SoupDocumentSubType::Task { .. })) =>
        {
            Ok(Record {
                reference: RecordRef {
                    entity_type: EntityType::Document,
                    id: document.id,
                    title: document.name,
                    database_id: None,
                },
                created_at: document.created_at,
                updated_at: document.updated_at,
                properties: document.extra.properties,
            })
        }
        (RecordSource::Documents, SoupItem::Document(document))
            if !matches!(document.sub_type, Some(SoupDocumentSubType::Task { .. })) =>
        {
            Ok(Record {
                reference: RecordRef {
                    entity_type: EntityType::Document,
                    id: document.id,
                    title: document.name,
                    database_id: None,
                },
                created_at: document.created_at,
                updated_at: document.updated_at,
                properties: document.extra.properties,
            })
        }
        (RecordSource::Projects, SoupItem::Project(project)) => Ok(Record {
            reference: RecordRef {
                entity_type: EntityType::Project,
                id: project.id,
                title: project.name,
                database_id: None,
            },
            created_at: project.created_at,
            updated_at: project.updated_at,
            properties: project.extra.properties,
        }),
        (RecordSource::DatabaseRows { table_id }, SoupItem::DatabaseRow(row))
            if row.table_id == *table_id =>
        {
            let title = row
                .extra
                .properties
                .iter()
                .find_map(|property| match &property.value {
                    Some(PropertyValue::Str(text)) if !text.trim().is_empty() => Some(text.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| "Untitled row".to_owned());
            Ok(Record {
                reference: RecordRef {
                    entity_type: EntityType::DatabaseRow,
                    id: row.id,
                    title,
                    database_id: Some(row.database_id),
                },
                created_at: row.created_at,
                updated_at: row.updated_at,
                properties: row.extra.properties,
            })
        }
        (_, other) => Err(QueryError::Invalid(format!(
            "the listing returned a {} outside the query's source",
            other.entity().entity_type
        ))),
    }
}

/// The value keys a record holds for a property; empty when it holds none.
fn group_keys(properties: &[SoupProperty], property_id: Uuid) -> Vec<String> {
    let Some(value) = properties
        .iter()
        .find(|property| property.definition.id == property_id)
        .and_then(|property| property.value.as_ref())
    else {
        return Vec::new();
    };
    match value {
        PropertyValue::SelectOption(ids) => ids.iter().map(Uuid::to_string).collect(),
        PropertyValue::EntityRef(references) => references
            .iter()
            .map(|reference| reference.entity_id.clone())
            .collect(),
        PropertyValue::Link(links) => links.clone(),
        PropertyValue::Str(text) => vec![text.clone()],
        PropertyValue::Bool(flag) => vec![flag.to_string()],
        PropertyValue::Num(number) => vec![number.to_string()],
        PropertyValue::Date(date) => vec![date.to_rfc3339()],
        PropertyValue::DateRange(_) => Vec::new(),
    }
}

/// A record's number for a property, when it holds one.
fn number(properties: &[SoupProperty], property_id: Uuid) -> Option<f64> {
    properties
        .iter()
        .find(|property| property.definition.id == property_id)
        .and_then(|property| match property.value {
            Some(PropertyValue::Num(value)) => Some(value),
            _ => None,
        })
}

fn dependencies(spec: &QuerySpec, viewer: &Viewer) -> QueryDependencies {
    let (entity_types, table_ids) = match &spec.source {
        RecordSource::Tasks | RecordSource::Documents => (vec![EntityType::Document], Vec::new()),
        RecordSource::Projects => (vec![EntityType::Project], Vec::new()),
        RecordSource::DatabaseRows { table_id } => (vec![EntityType::DatabaseRow], vec![*table_id]),
    };
    let mut property_ids: BTreeSet<Uuid> = spec
        .filters
        .properties
        .iter()
        .map(|filter| filter.property_id)
        .collect();
    if spec.filters.assigned_to_me {
        property_ids.insert(system_properties::SystemPropertyKey::ASSIGNEES_UUID);
    }
    match spec.query {
        QueryKind::GroupCount { property_id } | QueryKind::Sum { property_id } => {
            property_ids.insert(property_id);
        }
        QueryKind::Count | QueryKind::List { .. } => {}
    }
    QueryDependencies {
        entity_types,
        team_id: viewer.team_id,
        property_ids: property_ids.into_iter().collect(),
        table_ids,
    }
}

impl<Soup: SoupService> WorkspaceQueryImpl<Soup> {
    /// Read the source's records newest first, as the viewer, until `enough`
    /// says to stop or [`SCAN_LIMIT`] is reached. Returns whether every
    /// matching record was read.
    async fn scan(
        &self,
        viewer: &Viewer,
        spec: &QuerySpec,
        sort: SimpleSortMethod,
        window: &DateWindow,
        mut visit: impl FnMut(Record) -> bool + Send,
    ) -> Result<bool, QueryError> {
        let filter = soup_filter(spec, viewer, window);
        let mut cursor: Option<String> = None;
        let mut read = 0usize;
        loop {
            let query =
                match cursor.take() {
                    None => SoupQuery::new_sort_simple(sort, filter.clone()),
                    Some(cursor) => {
                        SoupQuery::new_cursor_simple(
                            Base64Str::<
                                CursorWithValAndFilter<Uuid, SimpleSortMethod, EntityFilterAst>,
                            >::new_from_string(cursor)
                            .decode_json()
                            .map_err(|e| {
                                QueryError::Listing(rootcause::Report::new(e).into_dynamic())
                            })?,
                        )
                    }
                };
            let page = self
                .soup
                .get_user_soup_with_properties(
                    SoupRequest {
                        soup_type: SoupType::Expanded,
                        limit: PAGE_SIZE,
                        cursor: query,
                        sort_direction: SoupSortDirection::Desc,
                        user: viewer.user_id.clone(),
                        // Every other kind is excluded, so emails never come into play.
                        email_preview_view: PreviewView::default(),
                        link_ids: Vec::new(),
                    },
                    None,
                )
                .await
                .map_err(|e| QueryError::Listing(rootcause::Report::new(e).into_dynamic()))?
                .type_erase();
            for enriched in page.items {
                read += 1;
                let record = record(&spec.source, enriched.item)?;
                // Soup applies the date bounds it can; rows have none, so
                // every record is checked here as well.
                if !window.contains(record.created_at, record.updated_at) {
                    continue;
                }
                if !visit(record) {
                    return Ok(true);
                }
            }
            match page.next_cursor {
                None => return Ok(true),
                Some(_) if read >= SCAN_LIMIT => return Ok(false),
                Some(next) => cursor = Some(next),
            }
        }
    }
}

impl<Soup: SoupService> WorkspaceQueryService for WorkspaceQueryImpl<Soup> {
    #[tracing::instrument(
        name = "workspace_query.run",
        skip_all,
        fields(source = ?spec.source, team_id = ?viewer.team_id, total_records, complete),
        err
    )]
    async fn run(&self, viewer: &Viewer, spec: &QuerySpec) -> Result<QueryResult, QueryError> {
        validate(spec)?;
        let as_of = Utc::now();
        let window = DateWindow::new(&spec.filters, as_of);
        let mut records: Vec<RecordRef> = Vec::new();
        let mut total: u64 = 0;
        let (value, complete) = match &spec.query {
            QueryKind::Count => {
                let complete = self
                    .scan(
                        viewer,
                        spec,
                        SimpleSortMethod::UpdatedAt,
                        &window,
                        |record| {
                            total += 1;
                            if records.len() < RECORDS_PER_RESULT {
                                records.push(record.reference);
                            }
                            true
                        },
                    )
                    .await?;
                // A count cannot pass 2^53, so f64 holds it exactly.
                (
                    QueryValue::Number {
                        value: total as f64,
                    },
                    complete,
                )
            }
            QueryKind::Sum { property_id } => {
                let mut sum = 0.0;
                let complete = self
                    .scan(
                        viewer,
                        spec,
                        SimpleSortMethod::UpdatedAt,
                        &window,
                        |record| {
                            if let Some(value) = number(&record.properties, *property_id) {
                                sum += value;
                                total += 1;
                                if records.len() < RECORDS_PER_RESULT {
                                    records.push(record.reference);
                                }
                            }
                            true
                        },
                    )
                    .await?;
                (QueryValue::Number { value: sum }, complete)
            }
            QueryKind::GroupCount { property_id } => {
                let mut groups: Vec<GroupCount> = Vec::new();
                let complete = self
                    .scan(
                        viewer,
                        spec,
                        SimpleSortMethod::UpdatedAt,
                        &window,
                        |record| {
                            total += 1;
                            let keys = group_keys(&record.properties, *property_id);
                            let keys: Vec<Option<String>> = if keys.is_empty() {
                                vec![None]
                            } else {
                                keys.into_iter().map(Some).collect()
                            };
                            for key in keys {
                                let index = match groups.iter().position(|group| group.key == key) {
                                    Some(index) => index,
                                    None => {
                                        groups.push(GroupCount {
                                            key,
                                            count: 0,
                                            records: Vec::new(),
                                        });
                                        groups.len() - 1
                                    }
                                };
                                if let Some(group) = groups.get_mut(index) {
                                    group.count += 1;
                                    if group.records.len() < RECORDS_PER_GROUP {
                                        group.records.push(record.reference.clone());
                                    }
                                }
                            }
                            if records.len() < RECORDS_PER_RESULT {
                                records.push(record.reference);
                            }
                            true
                        },
                    )
                    .await?;
                groups.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.key.cmp(&b.key)));
                (QueryValue::Groups { groups }, complete)
            }
            QueryKind::List { limit, sort } => {
                let limit = usize::from(*limit);
                let method = match sort {
                    ListSort::RecentlyUpdated => SimpleSortMethod::UpdatedAt,
                    ListSort::RecentlyCreated => SimpleSortMethod::CreatedAt,
                };
                let mut rows: Vec<ListedRecord> = Vec::new();
                self.scan(viewer, spec, method, &window, |record| {
                    records.push(record.reference.clone());
                    rows.push(ListedRecord {
                        record: record.reference,
                        created_at: record.created_at,
                        updated_at: record.updated_at,
                    });
                    rows.len() < limit
                })
                .await?;
                total = rows.len() as u64;
                // A list shows the first rows; it is complete by definition.
                (QueryValue::Rows { rows }, true)
            }
        };
        tracing::Span::current().record("total_records", total);
        tracing::Span::current().record("complete", complete);
        Ok(QueryResult {
            value,
            as_of,
            records,
            total_records: total,
            complete,
            dependencies: dependencies(spec, viewer),
        })
    }
}
