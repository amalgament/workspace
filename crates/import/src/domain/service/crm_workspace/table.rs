//! Writing the table of contacts without an email address
//! ([`super::plan::TablePlan`]) as one Macro database: do-not-contact for
//! every row's person first, then the database, its columns and its rows,
//! shared with the team when the plan is. A stop after the database is
//! made and before its ledger row is settled makes it again on resume, as
//! for pipelines. A table an earlier import made (a teammate's shared one,
//! or this person's own) is reused: only the rows it lacks, by source
//! contact id, are appended.

use macro_user_id::user_id::MacroUserIdStr;
use std::collections::HashSet;

use models_databases::{
    CellValue, CellWrite, ColumnChange, ColumnId, ColumnKind, DatabaseOp, NewColumn, RowsChange,
    TableId,
};
use uuid::Uuid;

use super::plan::{TablePlan, TableRow, WITHOUT_EMAIL_COLUMNS, WITHOUT_EMAIL_SOURCE_ID};
use crate::domain::ports::{CrmWriteError, CrmWriter, SharedEntity, WorkspaceWriter};

/// A column's id: stable, from the database and the column's name.
fn column_id(database: Uuid, name: &str) -> ColumnId {
    ColumnId::from_uuid(Uuid::new_v5(&database, format!("column/{name}").as_bytes()))
}

fn failed(what: &str, error: anyhow::Error) -> CrmWriteError {
    CrmWriteError::Failed(error.context(format!("{what} the contacts without email table")))
}

/// Write `table` for `user`; returns the database id.
pub(super) async fn write_table<C: WorkspaceWriter>(
    workspace: &C,
    crm: &dyn CrmWriter,
    user: &MacroUserIdStr<'static>,
    source: &str,
    table: &TablePlan,
    shared: bool,
) -> Result<Uuid, CrmWriteError> {
    // As for any contact: no one is reachable before their state is held.
    for dnd in &table.do_not_contact {
        crm.record_do_not_contact(user, source, dnd).await?;
    }
    let created = workspace
        .create_database(user, &table.name)
        .await
        .map_err(|error| failed("creating", error))?;
    let database = created.database_id;
    let mut ops: Vec<DatabaseOp> = WITHOUT_EMAIL_COLUMNS
        .iter()
        .map(|name| DatabaseOp::Column {
            table: created.table,
            column: column_id(database, name),
            change: ColumnChange::Create {
                definition: NewColumn::New {
                    name: (*name).to_owned(),
                    kind: ColumnKind::Text,
                    options: Vec::new(),
                    infer_type: false,
                },
                after: None,
            },
        })
        .collect();
    if !table.rows.is_empty() {
        ops.push(insert_rows(
            database,
            created.table,
            created.title_column,
            table.rows.iter(),
        ));
    }
    workspace
        .apply_database_ops(user, database, ops)
        .await
        .map_err(|error| failed("filling", error))?;
    if shared {
        workspace
            .share_with_team(user, SharedEntity::Database(database))
            .await
            .map_err(|error| failed("sharing", error))?;
    }
    Ok(database)
}

/// The op inserting `rows` into `table` of `database`, the name in
/// `title` and each value in its column.
fn insert_rows<'a>(
    database: Uuid,
    table: TableId,
    title: ColumnId,
    rows: impl Iterator<Item = &'a TableRow>,
) -> DatabaseOp {
    DatabaseOp::Rows {
        table,
        change: RowsChange::Insert {
            rows: rows
                .map(|row| {
                    std::iter::once(CellWrite {
                        column: title,
                        value: CellValue::Text(row.name.clone()),
                    })
                    .chain(row.values.iter().map(|(column, value)| CellWrite {
                        column: column_id(database, column),
                        value: CellValue::Text(value.clone()),
                    }))
                    .collect()
                })
                .collect(),
            ids: None,
        },
    }
}

/// The source contact id a row was written with.
fn source_id(row: &TableRow) -> Option<&str> {
    row.values
        .iter()
        .find(|(column, _)| column == WITHOUT_EMAIL_SOURCE_ID)
        .map(|(_, value)| value.as_str())
}

/// Bring `database`, the table an earlier import made, up to `table`:
/// do-not-contact for every row's person first, as when it was made, then
/// the rows it has no row for, matched by source contact id. Returns the
/// database id.
pub(super) async fn append_missing_rows<C: WorkspaceWriter>(
    workspace: &C,
    crm: &dyn CrmWriter,
    user: &MacroUserIdStr<'static>,
    source: &str,
    table: &TablePlan,
    database: Uuid,
) -> Result<Uuid, CrmWriteError> {
    for dnd in &table.do_not_contact {
        crm.record_do_not_contact(user, source, dnd).await?;
    }
    let source_column = column_id(database, WITHOUT_EMAIL_SOURCE_ID);
    let existing = workspace
        .existing_table(user, database, source_column)
        .await
        .map_err(|error| failed("reading", error))?;
    let present: HashSet<&str> = existing.values.iter().map(String::as_str).collect();
    let missing: Vec<&TableRow> = table
        .rows
        .iter()
        .filter(|row| source_id(row).is_none_or(|id| !present.contains(id)))
        .collect();
    if missing.is_empty() {
        return Ok(database);
    }
    // The title is the column the database started with: the first that is
    // none of the columns the import added.
    let added: Vec<ColumnId> = WITHOUT_EMAIL_COLUMNS
        .iter()
        .map(|name| column_id(database, name))
        .collect();
    let title = existing
        .columns
        .iter()
        .copied()
        .find(|column| !added.contains(column))
        .ok_or_else(|| {
            failed(
                "reading",
                anyhow::anyhow!("database {database} has no title column"),
            )
        })?;
    workspace
        .apply_database_ops(
            user,
            database,
            vec![insert_rows(
                database,
                existing.table,
                title,
                missing.into_iter(),
            )],
        )
        .await
        .map_err(|error| failed("adding to", error))?;
    Ok(database)
}
