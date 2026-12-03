//! A query spec as the Soup filter that reads its records.
//!
//! Every kind the spec does not read is switched off with a filter that can
//! match nothing, so Soup returns only the source's records, each already
//! through Soup's access check.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use document_sub_type::DocumentSubType;
use filter_ast::Expr;
use item_filters::ast::calendar_event::CalendarEventLiteral;
use item_filters::ast::call::CallLiteral;
use item_filters::ast::channel::{ChannelLiteral, ChannelThreadLiteral};
use item_filters::ast::chat::ChatLiteral;
use item_filters::ast::crm_company::CrmCompanyLiteral;
use item_filters::ast::database_row::DatabaseRowLiteral;
use item_filters::ast::date::DateLiteral;
use item_filters::ast::document::DocumentLiteral;
use item_filters::ast::email::EmailLiteral;
use item_filters::ast::foreign_entity::ForeignEntityLiteral;
use item_filters::ast::project::ProjectLiteral;
use item_filters::ast::properties::{
    EntityRefId, PropertiesLiteral, PropertyEntityType, PropertyMatchValue,
};
use item_filters::ast::{EmailFilterAst, EntityFilterAst};
use system_properties::SystemPropertyKey;
use uuid::Uuid;

use super::models::{
    MAX_LIST_LIMIT, MAX_MATCH_VALUES, MAX_PROPERTY_FILTERS, MAX_WITHIN_DAYS, PropertyMatch,
    QueryError, QueryFilters, QueryKind, QuerySpec, RecordSource, Viewer,
};

/// The time window a spec's date filters keep, checked again on each record.
#[derive(Debug, Clone, Copy)]
pub(super) struct DateWindow {
    pub(super) updated_since: Option<DateTime<Utc>>,
    pub(super) created_since: Option<DateTime<Utc>>,
}

impl DateWindow {
    pub(super) fn new(filters: &QueryFilters, now: DateTime<Utc>) -> Self {
        let since = |days: Option<u16>| days.map(|days| now - Duration::days(i64::from(days)));
        Self {
            updated_since: since(filters.updated_within_days),
            created_since: since(filters.created_within_days),
        }
    }

    pub(super) fn contains(&self, created_at: DateTime<Utc>, updated_at: DateTime<Utc>) -> bool {
        self.updated_since.is_none_or(|since| updated_at >= since)
            && self.created_since.is_none_or(|since| created_at >= since)
    }
}

/// Refuse a spec the query layer cannot answer as asked.
pub(crate) fn validate(spec: &QuerySpec) -> Result<(), QueryError> {
    let filters = &spec.filters;
    if filters.properties.len() > MAX_PROPERTY_FILTERS {
        return Err(QueryError::Invalid(format!(
            "at most {MAX_PROPERTY_FILTERS} property filters"
        )));
    }
    for filter in &filters.properties {
        if filter.values.is_empty() || filter.values.len() > MAX_MATCH_VALUES {
            return Err(QueryError::Invalid(format!(
                "a property filter matches 1 to {MAX_MATCH_VALUES} values"
            )));
        }
        for value in &filter.values {
            if let PropertyMatch::Entity(id) = value {
                EntityRefId::new(id.clone()).map_err(|e| QueryError::Invalid(e.to_string()))?;
            }
        }
    }
    if filters.assigned_to_me && spec.source != RecordSource::Tasks {
        return Err(QueryError::Invalid(
            "assigned to me applies only to tasks".to_owned(),
        ));
    }
    for days in [filters.updated_within_days, filters.created_within_days]
        .into_iter()
        .flatten()
    {
        if days == 0 || days > MAX_WITHIN_DAYS {
            return Err(QueryError::Invalid(format!(
                "a date window is 1 to {MAX_WITHIN_DAYS} days"
            )));
        }
    }
    if let QueryKind::List { limit, .. } = spec.query
        && (limit == 0 || limit > MAX_LIST_LIMIT)
    {
        return Err(QueryError::Invalid(format!(
            "a list shows 1 to {MAX_LIST_LIMIT} rows"
        )));
    }
    Ok(())
}

/// The property entity type a source's properties are stored under.
fn property_entity_type(source: &RecordSource) -> PropertyEntityType {
    match source {
        RecordSource::Tasks => PropertyEntityType::Task,
        RecordSource::Documents => PropertyEntityType::Document,
        RecordSource::Projects => PropertyEntityType::Project,
        RecordSource::DatabaseRows { .. } => PropertyEntityType::DatabaseRow,
    }
}

/// The spec's property conditions, ANDed: each holds any of its values.
fn properties_filter(spec: &QuerySpec, viewer: &Viewer) -> Option<Expr<PropertiesLiteral>> {
    let entity_type = Some(property_entity_type(&spec.source));
    let mut conditions: Vec<Expr<PropertiesLiteral>> = spec
        .filters
        .properties
        .iter()
        .filter_map(|filter| {
            filter
                .values
                .iter()
                .filter_map(|value| {
                    let value = match value {
                        PropertyMatch::Option(id) => PropertyMatchValue::SelectOption(*id),
                        // Validated before the filter is built.
                        PropertyMatch::Entity(id) => {
                            PropertyMatchValue::EntityRef(EntityRefId::new(id.clone()).ok()?)
                        }
                    };
                    Some(Expr::val(PropertiesLiteral {
                        property_definition_id: filter.property_id,
                        entity_type,
                        value,
                    }))
                })
                .reduce(Expr::or)
        })
        .collect();
    if spec.filters.assigned_to_me
        && let Ok(me) = EntityRefId::new(viewer.user_id.as_ref().to_owned())
    {
        conditions.push(Expr::val(PropertiesLiteral {
            property_definition_id: SystemPropertyKey::ASSIGNEES_UUID,
            entity_type,
            value: PropertyMatchValue::EntityRef(me),
        }));
    }
    conditions.into_iter().reduce(Expr::and)
}

/// Date bounds pushed down to the document and project legs.
fn dated<L>(
    window: &DateWindow,
    updated: impl Fn(DateLiteral) -> L,
    created: impl Fn(DateLiteral) -> L,
) -> Option<Expr<L>> {
    let mut bounds = Vec::new();
    if let Some(since) = window.updated_since {
        bounds.push(Expr::val(updated(DateLiteral::GreaterThanOrEqual(since))));
    }
    if let Some(since) = window.created_since {
        bounds.push(Expr::val(created(DateLiteral::GreaterThanOrEqual(since))));
    }
    bounds.into_iter().reduce(Expr::and)
}

fn and_maybe<L>(base: Expr<L>, extra: Option<Expr<L>>) -> Expr<L> {
    match extra {
        Some(extra) => Expr::and(base, extra),
        None => base,
    }
}

/// The Soup filter that reads exactly the spec's source.
pub(super) fn soup_filter(
    spec: &QuerySpec,
    viewer: &Viewer,
    window: &DateWindow,
) -> EntityFilterAst {
    let nothing_documents = Expr::val(DocumentLiteral::Id(Uuid::nil()));
    let nothing_projects = Expr::val(ProjectLiteral::ProjectIdSelf(Uuid::nil()));
    let task = || Expr::val(DocumentLiteral::SubType(DocumentSubType::Task));
    let document_dates = dated(
        window,
        DocumentLiteral::UpdatedAt,
        DocumentLiteral::CreatedAt,
    );
    let (document_filter, project_filter, database_row_filter) = match &spec.source {
        RecordSource::Tasks => (and_maybe(task(), document_dates), nothing_projects, None),
        RecordSource::Documents => (
            and_maybe(Expr::is_not(task()), document_dates),
            nothing_projects,
            None,
        ),
        RecordSource::Projects => (
            nothing_documents,
            dated(window, ProjectLiteral::UpdatedAt, ProjectLiteral::CreatedAt)
                // Soup has no "every project" literal; a negated nil id is one.
                .map_or_else(
                    || Expr::is_not(Expr::val(ProjectLiteral::ProjectIdSelf(Uuid::nil()))),
                    |dates| dates,
                ),
            None,
        ),
        RecordSource::DatabaseRows { table_id } => (
            nothing_documents,
            nothing_projects,
            Some(Arc::new(Expr::val(DatabaseRowLiteral::TableId(*table_id)))),
        ),
    };
    EntityFilterAst {
        favorites_only: None,
        crm_association: None,
        calendar_event_filter: Some(Arc::new(Expr::val(CalendarEventLiteral::Id(Uuid::nil())))),
        document_filter: Some(Arc::new(document_filter)),
        project_filter: Some(Arc::new(project_filter)),
        chat_filter: Some(Arc::new(Expr::val(ChatLiteral::ChatId(Uuid::nil())))),
        email_filter: EmailFilterAst {
            tree: Some(Arc::new(Expr::val(EmailLiteral::ThreadId(Uuid::nil())))),
            crm_scope: None,
        },
        channel_filter: Some(Arc::new(Expr::val(ChannelLiteral::ChannelId(Uuid::nil())))),
        channel_thread_filter: Some(Arc::new(Expr::val(ChannelThreadLiteral::ThreadId(
            Uuid::nil(),
        )))),
        call_filter: Some(Arc::new(Expr::val(CallLiteral::CallId(Uuid::nil())))),
        crm_company_filter: Some(Arc::new(Expr::val(CrmCompanyLiteral::Id(Uuid::nil())))),
        crm_contact_filter: None,
        foreign_entity_filter: Some(Arc::new(Expr::val(ForeignEntityLiteral::Id(Uuid::nil())))),
        github_pull_request_filter: None,
        // Agent sessions, initiatives and rows are opt-in: left empty, they
        // are excluded.
        agent_session_filter: None,
        initiative_filter: None,
        database_row_filter,
        properties_filter: properties_filter(spec, viewer).map(Arc::new),
    }
}
