//! Read a person's write to a pipeline's table as what it did to the
//! pipeline's entries: the pipeline its database backs (CRM), and for each
//! changed entry whether the write touched the Stage column and from what to
//! what (the database's change journal). Trusted reads: the routine's access
//! to the pipeline is checked at admission, like any event's.

use std::sync::Arc;

use crm::domain::pipelines::PipelineRepo;
use databases::domain::catalog::option_labels;
use databases::domain::events::{
    ChangedRowKind, DatabaseTablesChangedMetadata, TableVersionChange,
};
use databases::domain::storage::{DatabaseStorageService, VersionRow};
use models_databases::{CellValue, ColumnId, OptionId, OptionRef};
use rootcause::Report;

use crate::domain::event_runs::PipelineChanges;
use crate::domain::event_trigger::{PipelineRowChange, PipelineTableChange};

#[cfg(test)]
mod test;

/// The column a pipeline's stages live in, by name, as the pipeline tools
/// find it.
const STAGE_FIELD: &str = "Stage";

pub struct PipelineChangesAdapter<R, D> {
    pipelines: R,
    databases: Arc<D>,
}

impl<R, D> PipelineChangesAdapter<R, D> {
    pub fn new(pipelines: R, databases: Arc<D>) -> Self {
        Self {
            pipelines,
            databases,
        }
    }
}

/// A Stage cell's label: its first option, named by the column's options.
fn stage_label(value: Option<&CellValue>, options: &[(OptionId, String)]) -> Option<String> {
    let Some(CellValue::Options(chosen)) = value else {
        return None;
    };
    match chosen.first()? {
        OptionRef::Id(id) => options
            .iter()
            .find(|(option, _)| option == id)
            .map(|(_, label)| label.clone()),
        OptionRef::Label(label) => Some(label.clone()),
    }
}

/// What one table version did to a pipeline's entries: added and changed
/// rows (removed ones start nothing), each changed one with its Stage before
/// and after when `touched` says the version wrote its Stage column.
fn entry_changes(
    pipeline_id: macro_uuid::Uuid,
    table: &TableVersionChange,
    stage: Option<&(ColumnId, Vec<(OptionId, String)>)>,
    touched: &[VersionRow],
) -> PipelineTableChange {
    let rows = table
        .rows
        .iter()
        .filter(|row| row.kind != ChangedRowKind::Removed)
        .map(|row| PipelineRowChange {
            row_id: row.row_id.into_uuid(),
            kind: row.kind,
            stage: stage.and_then(|(column, options)| {
                touched
                    .iter()
                    .find(|version_row| {
                        version_row.row == row.row_id && version_row.columns.contains(column)
                    })
                    .map(|version_row| {
                        (
                            stage_label(version_row.before.get(column), options),
                            stage_label(version_row.after.get(column), options),
                        )
                    })
            }),
        })
        .collect();
    PipelineTableChange {
        pipeline_id,
        table_id: table.table_id.into_uuid(),
        rows,
        more_rows: u64::from(table.more_rows),
    }
}

impl<R: PipelineRepo, D: DatabaseStorageService> PipelineChanges for PipelineChangesAdapter<R, D> {
    async fn pipeline_changes(
        &self,
        write: &DatabaseTablesChangedMetadata,
    ) -> Result<Vec<PipelineTableChange>, Report> {
        // A write that names no rows starts nothing; most others are to
        // plain databases, which one indexed read tells apart.
        if write.tables.iter().all(|table| table.rows.is_empty()) {
            return Ok(Vec::new());
        }
        let Some(pipeline) = self
            .pipelines
            .live_for_database(write.database_id)
            .await
            .map_err(|error| Report::new(error).into_dynamic())?
        else {
            return Ok(Vec::new());
        };
        let Some(table) = write
            .tables
            .iter()
            .find(|table| table.table_id == pipeline.table_id && !table.rows.is_empty())
        else {
            return Ok(Vec::new());
        };
        let changed = table
            .rows
            .iter()
            .any(|row| row.kind == ChangedRowKind::Changed);
        // The Stage column and its options, and what this version wrote.
        let mut stage: Option<(ColumnId, Vec<(OptionId, String)>)> = None;
        let mut touched = Vec::new();
        if changed {
            let schema = self
                .databases
                .storage_tables(pipeline.database_id)
                .await
                .map_err(|error| Report::new(error).into_dynamic())?;
            stage = schema
                .iter()
                .find(|detail| detail.table.id == pipeline.table_id)
                .and_then(|detail| {
                    detail
                        .columns
                        .iter()
                        .find(|column| column.name().eq_ignore_ascii_case(STAGE_FIELD))
                })
                .map(|column| (column.column.id, option_labels(&column.definition)));
            if stage.is_some() {
                touched = self
                    .databases
                    .storage_version_rows(pipeline.database_id, pipeline.table_id, table.version)
                    .await
                    .map_err(|error| Report::new(error).into_dynamic())?;
            }
        }
        Ok(vec![entry_changes(
            pipeline.id,
            table,
            stage.as_ref(),
            &touched,
        )])
    }
}
