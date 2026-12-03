//! Upsert of one entry by a key field, for data feeds: the one entry whose
//! key field holds the key is changed, a new one is added only when the
//! caller names the record it tracks, and anything else is handed back for a
//! person. Field names and values follow the same rules as an update.

use databases::domain::{
    models::{OpBatch, RowId, Viewer},
    storage::StorageRowsQuery,
};
use entity_access::domain::{
    models::{EditAccessLevel, EntityAccessReceipt, EntityType, ViewAccessLevel},
    ports::EntityAccessService,
};
use models_databases::{
    CellValue, CellWrite, DatabaseOp, EntityRef, OpResult, RowChange, RowChanges, RowsChange,
    RowsResult,
    views::{
        Conjunction, FilterCondition, FilterGroup, FilterNode, FilterTest, NumberOperator,
        TextOperator, ViewQuery,
    },
};
use models_properties::service::property_value::PropertyValue;
use uuid::Uuid;

use super::{
    FieldInput, FieldKind, FieldValue, PipelineField, PipelineOverview,
    PipelineWorkflowServiceImpl, WorkflowError, fields,
    ops::{STAGE_FIELD, cells},
};
use crate::domain::{
    feed::{
        models::{StageMove, StageRule},
        stages::{StageDecision, decide},
    },
    pipelines::{PipelineRecordType, PipelineService},
    service::CrmService,
};

/// One entry to change or add, found by a key field.
#[derive(Debug, Clone)]
pub struct EntryUpsert {
    /// The only team whose pipeline this may be.
    pub team: Uuid,
    /// The text or number field whose value names the entry.
    pub key_field: String,
    /// Fields to set, by name, the key field among them. Nothing here
    /// empties a field.
    pub set: Vec<(String, FieldInput)>,
    /// The company or contact a new entry tracks; without it no entry is
    /// added.
    pub create: Option<Uuid>,
    /// Forward-only stages.
    pub stages: Option<StageRule>,
    /// Only an entry in one of these stages counts as the match.
    pub match_stages: Vec<String>,
    /// Fields written to an existing entry only while empty there.
    pub fill_if_empty: Vec<String>,
    /// Fields written when the entry is added and never after.
    pub create_only: Vec<String>,
    /// Text fields added to, on a new line, never replaced.
    pub append: Vec<String>,
    /// The only columns that may be set, when the caller is held to a list.
    pub allowed: Option<Vec<Uuid>>,
}

/// Longest text an appended-to field may grow to, in characters.
const MAX_APPENDED_CHARS: usize = crate::domain::feed::models::MAX_APPENDED_CHARS;

fn listed(list: &[String], field: &str) -> bool {
    list.iter().any(|name| same_name(name, field))
}

/// What an entry upsert did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryUpserted {
    /// Added a new entry.
    Created {
        /// The entry.
        entry: RowId,
        /// The fields written.
        written: Vec<String>,
    },
    /// Changed the one entry holding the key.
    Updated {
        /// The entry.
        entry: RowId,
        /// What became of the stage, when one was set under a rule.
        stage: Option<StageMove>,
        /// The fields written.
        written: Vec<String>,
    },
    /// No entry holds the key and none may be added; nothing was written.
    NoMatch,
    /// Several entries hold the key; nothing was written.
    Several(Vec<RowId>),
}

/// Entry upserts by key.
pub trait PipelineEntryUpsert: Send + Sync + 'static {
    /// The pipeline, when `viewer` may change its entries.
    fn editable(
        &self,
        viewer: &Viewer,
        pipeline: Uuid,
    ) -> impl Future<Output = Result<PipelineOverview, WorkflowError>> + Send;

    /// Change the entry whose key field holds the key, or add it.
    fn upsert(
        &self,
        viewer: &Viewer,
        pipeline: Uuid,
        request: EntryUpsert,
    ) -> impl Future<Output = Result<EntryUpserted, WorkflowError>> + Send;
}

/// Whether a stored cell holds exactly the key.
fn holds_key(stored: Option<&PropertyValue>, key: &CellValue) -> bool {
    match (stored, key) {
        (Some(PropertyValue::Str(stored)), CellValue::Text(key)) => stored == key,
        (Some(PropertyValue::Num(stored)), CellValue::Number(key)) => stored == key,
        _ => false,
    }
}

fn same_name(left: &str, right: &str) -> bool {
    left.trim().eq_ignore_ascii_case(right.trim())
}

/// The stage `set` asks for, when it names one.
fn wanted_stage(set: &[(String, FieldInput)]) -> Option<&str> {
    set.iter()
        .find(|(name, _)| same_name(name, STAGE_FIELD))
        .and_then(|(_, input)| match input {
            FieldInput::One(label) => Some(label.as_str()),
            FieldInput::Many(_) | FieldInput::Clear => None,
        })
}

/// Refuse a rule naming a stage the pipeline does not have.
fn check_rule(stage: &PipelineField, rule: &StageRule) -> Result<(), WorkflowError> {
    if rule.order.is_empty() {
        return Err(WorkflowError::Invalid(
            "A stage rule lists the stages in order.".into(),
        ));
    }
    for label in rule
        .order
        .iter()
        .chain(&rule.terminal)
        .chain(&rule.any_time)
    {
        stage.option(label).map_err(WorkflowError::Invalid)?;
    }
    Ok(())
}

impl<Pipelines, Crm, Access> PipelineWorkflowServiceImpl<Pipelines, Crm, Access>
where
    Pipelines: PipelineService,
    Crm: CrmService,
    Access: EntityAccessService,
{
    /// The rows whose `field` cell holds exactly `key`, oldest first.
    async fn rows_with_key(
        &self,
        receipt: &EntityAccessReceipt<ViewAccessLevel>,
        field: &PipelineField,
        key: &CellValue,
    ) -> Result<Vec<databases::domain::storage::StorageRow>, WorkflowError> {
        let test = match key {
            CellValue::Text(text) => FilterTest::Text {
                operator: TextOperator::Is,
                value: text.clone(),
            },
            CellValue::Number(number) => FilterTest::Number {
                operator: NumberOperator::Is,
                value: *number,
            },
            _ => return Ok(Vec::new()),
        };
        let query = || ViewQuery {
            filter: Some(FilterGroup {
                conjunction: Conjunction::And,
                conditions: vec![FilterNode::Condition(FilterCondition {
                    column: field.id,
                    test: test.clone(),
                })],
            }),
            sort: Vec::new(),
        };
        let mut found = Vec::new();
        let mut after = None;
        loop {
            let page = self
                .pipelines
                .query_rows(
                    receipt.clone(),
                    StorageRowsQuery {
                        after,
                        query: query(),
                        row_ids: None,
                    },
                )
                .await?;
            // The filter narrows; the exact comparison decides.
            found.extend(
                page.rows
                    .into_iter()
                    .filter(|row| holds_key(row.cells.get(&field.id), key)),
            );
            match page.next {
                Some(next) => after = Some(next),
                None => break,
            }
        }
        found.sort_by_key(|row| row.row_id);
        Ok(found)
    }
}

impl<Pipelines, Crm, Access> PipelineEntryUpsert
    for PipelineWorkflowServiceImpl<Pipelines, Crm, Access>
where
    Pipelines: PipelineService,
    Crm: CrmService,
    Access: EntityAccessService,
{
    #[tracing::instrument(skip_all, fields(pipeline = %pipeline), err)]
    async fn editable(
        &self,
        viewer: &Viewer,
        pipeline: Uuid,
    ) -> Result<PipelineOverview, WorkflowError> {
        let receipt = self.receipt::<EditAccessLevel>(viewer, pipeline).await?;
        let view = receipt.try_into_requirement::<ViewAccessLevel>()?;
        self.overview(&view).await
    }

    #[tracing::instrument(skip_all, fields(pipeline = %pipeline), err)]
    async fn upsert(
        &self,
        viewer: &Viewer,
        pipeline: Uuid,
        request: EntryUpsert,
    ) -> Result<EntryUpserted, WorkflowError> {
        let receipt = self.receipt::<EditAccessLevel>(viewer, pipeline).await?;
        let view = receipt.clone().try_into_requirement::<ViewAccessLevel>()?;
        let overview = self.overview(&view).await?;
        // A grant from another team's pipeline never brings it in reach.
        if overview.pipeline.pipeline.team_id != request.team {
            return Err(WorkflowError::Invalid(
                "This pipeline does not belong to this team.".into(),
            ));
        }
        let key_field = overview.field(&request.key_field)?;
        // A caller held to an approved list is held to those columns, not to
        // their names: a different column given an approved name is refused.
        if let Some(allowed) = &request.allowed {
            for name in
                std::iter::once(&request.key_field).chain(request.set.iter().map(|(name, _)| name))
            {
                let field = overview.field(name)?;
                if !allowed.contains(field.id.as_uuid()) {
                    return Err(WorkflowError::Invalid(format!(
                        "\"{}\" is not a field this app was allowed to set in this pipeline.",
                        field.name
                    )));
                }
            }
        }
        if !matches!(key_field.kind, FieldKind::Text | FieldKind::Number) {
            return Err(WorkflowError::Invalid(format!(
                "\"{}\" cannot be the key: a key field holds text or a number.",
                key_field.name
            )));
        }
        let key_input = request
            .set
            .iter()
            .find(|(name, _)| same_name(name, &key_field.name))
            .map(|(_, input)| input)
            .filter(|input| matches!(input, FieldInput::One(value) if !value.trim().is_empty()))
            .ok_or_else(|| {
                WorkflowError::Invalid(format!(
                    "Give a value for the key field \"{}\".",
                    key_field.name
                ))
            })?;
        let key = fields::cell_value(key_field, key_input, &viewer.user_id)
            .map_err(WorkflowError::Invalid)?;
        let stage_field = match &request.stages {
            Some(rule) => {
                let stage = overview.field(STAGE_FIELD)?;
                check_rule(stage, rule)?;
                Some(stage)
            }
            None => None,
        };
        let table = overview.pipeline.pipeline.table_id;
        let names = |set: &[(String, FieldInput)]| -> Vec<String> {
            set.iter()
                .filter_map(|(name, _)| overview.field(name).ok())
                .map(|field| field.name.clone())
                .collect()
        };

        // Every field a write mode names is one of the pipeline's, and an
        // appended-to field holds text.
        for name in request
            .fill_if_empty
            .iter()
            .chain(&request.create_only)
            .chain(&request.append)
        {
            overview.field(name)?;
        }
        for name in &request.append {
            let field = overview.field(name)?;
            if field.kind != FieldKind::Text {
                return Err(WorkflowError::Invalid(format!(
                    "\"{}\" cannot be added to: only a text field can.",
                    field.name
                )));
            }
        }
        let mut found = self.rows_with_key(&view, key_field, &key).await?;
        if !request.match_stages.is_empty() {
            let stage = overview.field(STAGE_FIELD)?;
            for label in &request.match_stages {
                stage.option(label).map_err(WorkflowError::Invalid)?;
            }
            // An entry that left these stages is history: it is not the
            // match, and it is not touched.
            found.retain(|row| {
                row.cells
                    .get(&stage.id)
                    .and_then(|cell| fields::field_value(stage, cell))
                    .is_some_and(|value| match value {
                        FieldValue::Labels(labels) => labels
                            .first()
                            .is_some_and(|label| listed(&request.match_stages, label)),
                        _ => false,
                    })
            });
        }
        let row = match found.as_slice() {
            [] => {
                let Some(record) = request.create else {
                    return Ok(EntryUpserted::NoMatch);
                };
                // A generic pipeline tracks no record, so a feed adds no
                // entry to it.
                let Some(record_type) = overview.pipeline.pipeline.record_type else {
                    return Err(WorkflowError::Invalid(format!(
                        "Pipeline \"{}\" tracks no company or contact, so an entry cannot be \
                         added for one.",
                        overview.pipeline.pipeline.name
                    )));
                };
                let record_field = overview
                    .record_field()
                    .ok_or_else(|| {
                        WorkflowError::Invalid(format!(
                            "Pipeline \"{}\" has lost its record field.",
                            overview.pipeline.pipeline.name
                        ))
                    })?
                    .id;
                self.access
                    .generate_entity_access_receipt::<ViewAccessLevel>(
                        &viewer.user_id,
                        None,
                        &record.to_string(),
                        match record_type {
                            PipelineRecordType::Company => EntityType::CrmCompany,
                            PipelineRecordType::Contact => EntityType::CrmContact,
                        },
                    )
                    .await
                    .map_err(|_| {
                        WorkflowError::Invalid(format!(
                            "{record} is not a CRM {} the person this runs as can see.",
                            record_type.as_str()
                        ))
                    })?;
                // A new entry may start at any stage the rule names.
                if let (Some(rule), Some(wanted)) = (&request.stages, wanted_stage(&request.set))
                    && decide(rule, None, wanted) == StageDecision::Unnamed
                {
                    return Err(WorkflowError::Invalid(format!(
                        "The stage rule does not name \"{wanted}\"."
                    )));
                }
                let mut row = cells(&overview, &request.set, viewer)?;
                row.insert(
                    0,
                    CellWrite {
                        column: record_field,
                        value: CellValue::Entities(vec![EntityRef {
                            entity_type: record_type.entity_kind(),
                            entity_id: record.to_string(),
                        }]),
                    },
                );
                let op = DatabaseOp::Rows {
                    table,
                    change: RowsChange::Insert {
                        rows: vec![row],
                        ids: None,
                    },
                };
                let (results, _) = self.apply(receipt, viewer, OpBatch::from(vec![op])).await?;
                let entry = results
                    .into_iter()
                    .find_map(|result| match result {
                        OpResult::Rows {
                            change: RowsResult::Inserted { rows },
                            ..
                        } => rows.first().copied(),
                        _ => None,
                    })
                    .ok_or_else(|| {
                        WorkflowError::Invalid("The entry could not be added.".into())
                    })?;
                return Ok(EntryUpserted::Created {
                    entry,
                    written: names(&request.set),
                });
            }
            [row] => row,
            several => {
                return Ok(EntryUpserted::Several(
                    several.iter().map(|row| row.row_id).collect(),
                ));
            }
        };

        let mut set = request.set;
        // The key is what found the entry; it is not written again. Nor is
        // a field kept for new entries, or one to fill that already holds
        // something.
        let holds = |name: &str| {
            overview.field(name).ok().is_some_and(|field| {
                row.cells
                    .get(&field.id)
                    .and_then(|cell| fields::field_value(field, cell))
                    .is_some()
            })
        };
        set.retain(|(name, _)| {
            !(same_name(name, &key_field.name)
                || listed(&request.create_only, name)
                || listed(&request.fill_if_empty, name) && holds(name))
        });
        for (name, input) in &mut set {
            if !listed(&request.append, name) {
                continue;
            }
            let field = overview.field(name)?;
            let before = row
                .cells
                .get(&field.id)
                .and_then(|cell| fields::field_value(field, cell));
            if let (Some(FieldValue::Text(before)), FieldInput::One(added)) = (before, &*input) {
                let joined = format!("{before}\n{added}");
                if joined.chars().count() > MAX_APPENDED_CHARS {
                    return Err(WorkflowError::Invalid(format!(
                        "Nothing was changed: \"{}\" is full ({MAX_APPENDED_CHARS} characters).",
                        field.name
                    )));
                }
                *input = FieldInput::One(joined);
            }
        }
        let mut stage = None;
        if let (Some(rule), Some(field), Some(wanted)) =
            (&request.stages, stage_field, wanted_stage(&set))
        {
            let current = row
                .cells
                .get(&field.id)
                .and_then(|cell| fields::field_value(field, cell))
                .and_then(|value| match value {
                    FieldValue::Labels(labels) => labels.into_iter().next(),
                    _ => None,
                });
            let moved = match decide(rule, current.as_deref(), wanted) {
                StageDecision::Go(moved) => moved,
                StageDecision::RefuseBackward => {
                    return Err(WorkflowError::Invalid(format!(
                        "Nothing was changed: \"{wanted}\" is an earlier stage than \"{}\".",
                        current.unwrap_or_default()
                    )));
                }
                StageDecision::Unnamed => {
                    return Err(WorkflowError::Invalid(format!(
                        "The stage rule does not name \"{wanted}\"."
                    )));
                }
            };
            if moved != StageMove::Moved {
                set.retain(|(name, _)| !same_name(name, STAGE_FIELD));
            }
            stage = Some(moved);
        }
        let written = names(&set);
        if !set.is_empty() {
            let op = DatabaseOp::Rows {
                table,
                change: RowsChange::Update {
                    changes: RowChanges::PerRow {
                        rows: vec![RowChange {
                            row: row.row_id,
                            cells: cells(&overview, &set, viewer)?,
                        }],
                    },
                },
            };
            self.apply(receipt, viewer, OpBatch::from(vec![op])).await?;
        }
        Ok(EntryUpserted::Updated {
            entry: row.row_id,
            stage,
            written,
        })
    }
}
