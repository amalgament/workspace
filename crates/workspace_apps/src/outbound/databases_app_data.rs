//! The data apps declare, read and written through the databases service
//! and its SQL engine as the person asking.

#[cfg(test)]
mod test;

use std::sync::Arc;

use bot_id::BotId;
use chrono::{DateTime, NaiveTime, SecondsFormat, Utc};
use contacts::domain::ports::ContactsService;
use database_sql::catalog::SelectOption;
use database_sql::fold::Cell;
use database_sql::run::OutcomeKind;
use databases::domain::models::{DatabaseError, OpBatch, TableDetail, Viewer};
use databases::domain::ports::{DatabaseRowReads, DatabasesService};
use databases::domain::receipt::database_receipt;
use databases::domain::sharing::DatabaseSharingService;
use databases_sql::{DatabasesSql, SqlError, SqlOutcome};
use entity_access::domain::models::{
    AccessError, EditAccessLevel, OwnerAccessLevel, ViewAccessLevel,
};
use entity_access::domain::ports::EntityAccessService;
use macro_user_id::user_id::MacroUserIdStr;
use models_databases::{
    CellValue, ColumnId, DatabaseId, DatabaseOp, OpResult, OptionId, RowChanges, RowId, RowsChange,
    RowsResult, TableId,
};
use models_permissions::share_permission::UpdateSharePermissionRequestV2;
use soup::domain::ports::SoupService;
use uuid::Uuid;

use crate::domain::models::{
    AppColumn, AppDataError, AppOption, AppRows, DataShareLevel, DataShareSkip, OpenableDatabase,
    RowWrite, SampledColumn, TableSample,
};
use crate::domain::ports::AppData;

/// [`AppData`] over the databases service, its SQL engine and entity
/// access.
pub struct DatabasesAppData<Databases, Access, Soup, Contacts> {
    databases: Arc<Databases>,
    access: Arc<Access>,
    sql: DatabasesSql<Databases, Access, Soup, Contacts>,
}

impl<D, A, S, C> Clone for DatabasesAppData<D, A, S, C> {
    fn clone(&self) -> Self {
        Self {
            databases: self.databases.clone(),
            access: self.access.clone(),
            sql: self.sql.clone(),
        }
    }
}

impl<D, A, S, C> DatabasesAppData<D, A, S, C> {
    /// The adapter over the databases service, entity access and the SQL
    /// engine built over the same two.
    pub fn new(databases: Arc<D>, access: Arc<A>, sql: DatabasesSql<D, A, S, C>) -> Self {
        Self {
            databases,
            access,
            sql,
        }
    }
}

fn viewer(user: &MacroUserIdStr<'static>) -> Viewer {
    Viewer {
        user_id: user.clone(),
        acting_bot: None,
    }
}

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> AppDataError {
    AppDataError::Internal(rootcause::Report::new(error).into_dynamic())
}

fn sql_error(error: SqlError) -> AppDataError {
    match error {
        SqlError::Infrastructure(report) => AppDataError::Internal(report),
        SqlError::NotFound => {
            AppDataError::Refused("This database is not available to you.".into())
        }
        SqlError::NotARead => AppDataError::Refused("readRows runs SELECT statements only.".into()),
        other @ (SqlError::WrittenTableNotInCatalog { .. }
        | SqlError::AlteredColumnNotInCatalog { .. }
        | SqlError::AlterWithoutAlteredColumn) => internal(other),
        // Compile and engine errors name only what the app's statement saw.
        other => AppDataError::Refused(other.to_string()),
    }
}

fn write_error(error: DatabaseError) -> AppDataError {
    match error {
        DatabaseError::InvalidOp(refusal) => AppDataError::Refused(refusal.reason),
        DatabaseError::Unauthorized => {
            AppDataError::Refused("You cannot change this table.".into())
        }
        DatabaseError::NotFound => {
            AppDataError::Refused("This database is not available to you.".into())
        }
        DatabaseError::Repo(report) => AppDataError::Internal(report),
        other => internal(other),
    }
}

/// A read's rows as plain JSON an app can use directly, keyed by column name.
/// A select cell is `{id, label, ids, labels}` (`id` and `label` its first
/// option, the lists every option, for multi-select), so a first-try app that
/// compares labels or ids works. A date at UTC midnight is a calendar day,
/// the form the grid stores a day in, and reads as `YYYY-MM-DD`; any other
/// date reads as its RFC 3339 instant.
fn rows(outcome: SqlOutcome) -> Result<AppRows, AppDataError> {
    let Some(result) = outcome.result else {
        return Ok(AppRows {
            column_info: Vec::new(),
            columns: Vec::new(),
            row_ids: Vec::new(),
            rows: Vec::new(),
            raw_rows: Vec::new(),
        });
    };
    let column_info = result
        .columns
        .iter()
        .map(|column| {
            Ok(AppColumn {
                name: column.name.clone(),
                kind: kind_name(column.kind)?,
                options: column
                    .options
                    .iter()
                    .map(|option| AppOption {
                        id: option.id.to_string(),
                        label: option.label.clone(),
                    })
                    .collect(),
            })
        })
        .collect::<Result<Vec<_>, AppDataError>>()?;
    let mut rows = Vec::with_capacity(result.rows.len());
    let mut raw_rows = Vec::with_capacity(result.rows.len());
    for row in result.rows {
        let mut labeled = serde_json::Map::new();
        let mut raw = serde_json::Map::new();
        for (column, cell) in result.columns.iter().zip(row) {
            let (value, raw_value) = match cell {
                Some(cell) => (app_cell(cell.clone(), &column.options)?, raw_cell(cell)?),
                None => (serde_json::Value::Null, serde_json::Value::Null),
            };
            labeled.insert(column.name.clone(), value);
            raw.insert(column.name.clone(), raw_value);
        }
        rows.push(labeled);
        raw_rows.push(raw);
    }
    Ok(AppRows {
        columns: column_info
            .iter()
            .map(|column| column.name.clone())
            .collect(),
        column_info,
        row_ids: result.row_ids.iter().map(ToString::to_string).collect(),
        rows,
        raw_rows,
    })
}

/// One table's sample: its columns, typed as its read typed them, and the
/// row the read returned. A refused read is the sample's error.
fn sample(
    database: Uuid,
    table: Uuid,
    detail: &TableDetail,
    read: Result<AppRows, AppDataError>,
) -> Result<TableSample, AppDataError> {
    let (read, error) = match read {
        Ok(read) => (Some(read), None),
        Err(AppDataError::Refused(reason)) => (None, Some(reason)),
        Err(other) => return Err(other),
    };
    let columns = detail
        .columns
        .iter()
        .map(|column| {
            let name = column.name().to_owned();
            let info = read
                .as_ref()
                .and_then(|read| read.column_info.iter().find(|info| info.name == name));
            SampledColumn {
                id: *column.column.id.as_uuid(),
                kind: info.map_or_else(|| UNKNOWN_KIND.to_owned(), |info| info.kind.clone()),
                multi: column.is_multi_valued(),
                options: info.map(|info| info.options.clone()).unwrap_or_default(),
                name,
            }
        })
        .collect();
    Ok(TableSample {
        database_id: database,
        table_id: table,
        sql_name: detail.sql_name.clone(),
        columns,
        sample_row: read.and_then(|read| read.rows.into_iter().next()),
        error,
    })
}

/// The type of a column the sample read did not return.
const UNKNOWN_KIND: &str = "unknown";

/// A column kind as its wire name, such as `select` or `dateRange`.
fn kind_name(kind: OutcomeKind) -> Result<String, AppDataError> {
    match serde_json::to_value(kind).map_err(internal)? {
        serde_json::Value::String(name) => Ok(name),
        other => Ok(other.to_string()),
    }
}

/// A date as an app reads it: a calendar day for UTC midnight, else the
/// instant.
fn app_date(at: DateTime<Utc>) -> String {
    if at.time() == NaiveTime::MIN {
        at.format("%Y-%m-%d").to_string()
    } else {
        at.to_rfc3339_opts(SecondsFormat::AutoSi, true)
    }
}

/// One cell's value as an app reads it.
fn app_cell(cell: Cell, options: &[SelectOption]) -> Result<serde_json::Value, AppDataError> {
    Ok(match cell {
        Cell::Options(ids) => {
            let label = |id: &OptionId| {
                options
                    .iter()
                    .find(|option| option.id == *id)
                    .map(|option| option.label.clone())
            };
            let Some(first) = ids.first() else {
                return Ok(serde_json::Value::Null);
            };
            serde_json::json!({
                "id": first.to_string(),
                "label": label(first),
                "ids": ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
                "labels": ids.iter().map(label).collect::<Vec<_>>(),
            })
        }
        Cell::Date(at) => serde_json::Value::String(app_date(at)),
        Cell::DateRange(range) => serde_json::json!({
            "start": app_date(range.start),
            "end": app_date(range.end),
        }),
        other => raw_cell(other)?,
    })
}

/// One cell's value in the raw shape: a cell is `{type, value}`, and the
/// app gets its value as the engine serializes it.
fn raw_cell(cell: Cell) -> Result<serde_json::Value, AppDataError> {
    Ok(serde_json::to_value(cell)
        .map_err(internal)?
        .get("value")
        .cloned()
        .unwrap_or(serde_json::Value::Null))
}

impl<D, A, S, C> AppData for DatabasesAppData<D, A, S, C>
where
    D: DatabasesService + DatabaseRowReads + DatabaseSharingService,
    A: EntityAccessService,
    S: SoupService,
    C: ContactsService,
{
    async fn openable_databases(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> Result<Vec<OpenableDatabase>, rootcause::Report> {
        let details = self
            .databases
            .database_details(viewer(user))
            .await
            .map_err(|error| rootcause::Report::new(error).into_dynamic())?;
        Ok(details
            .into_iter()
            .map(|detail| OpenableDatabase {
                id: *detail.database.id.as_uuid(),
                name: detail.database.name,
                table_ids: detail
                    .tables
                    .iter()
                    .map(|table| *table.table.id.as_uuid())
                    .collect(),
            })
            .collect())
    }

    async fn read_rows(
        &self,
        user: &MacroUserIdStr<'static>,
        database: Uuid,
        tables: &[Uuid],
        sql: &str,
    ) -> Result<AppRows, AppDataError> {
        let tables: Vec<TableId> = tables.iter().copied().map(TableId::from_uuid).collect();
        let outcome = self
            .sql
            .read_within(viewer(user), DatabaseId::from_uuid(database), &tables, sql)
            .await
            .map_err(sql_error)?;
        rows(outcome)
    }

    async fn write_row(
        &self,
        user: &MacroUserIdStr<'static>,
        acting_bot: Option<BotId>,
        database: Uuid,
        write: RowWrite,
    ) -> Result<Option<Uuid>, AppDataError> {
        let viewer = Viewer {
            user_id: user.clone(),
            acting_bot,
        };
        let database_id = DatabaseId::from_uuid(database);
        let receipt =
            database_receipt::<EditAccessLevel, _>(self.access.as_ref(), &viewer, database_id)
                .await
                .map_err(|error| match error {
                    AccessError::Unauthorized | AccessError::UnauthorizedWithMessage(_) => {
                        AppDataError::Refused("You cannot change this table.".into())
                    }
                    AccessError::NotFound(_) => {
                        AppDataError::Refused("This database is not available to you.".into())
                    }
                    other => internal(other),
                })?;
        let op = match write {
            RowWrite::Add { table_id, cells } => DatabaseOp::Rows {
                table: TableId::from_uuid(table_id),
                change: RowsChange::Insert {
                    rows: vec![cells],
                    ids: None,
                },
            },
            RowWrite::Update {
                table_id,
                row_id,
                cells,
            } => DatabaseOp::Rows {
                table: TableId::from_uuid(table_id),
                change: RowsChange::Update {
                    changes: RowChanges::Uniform {
                        rows: vec![RowId::from_uuid(row_id)],
                        cells,
                    },
                },
            },
        };
        let results = self
            .databases
            .apply_ops(receipt, viewer, OpBatch::from(vec![op]))
            .await
            .map_err(write_error)?;
        Ok(results.into_iter().find_map(|result| match result {
            OpResult::Rows {
                change: RowsResult::Inserted { rows },
                ..
            } => rows.first().map(|row| *row.as_uuid()),
            _ => None,
        }))
    }

    async fn delete_rows(
        &self,
        user: &MacroUserIdStr<'static>,
        database: Uuid,
        table: Uuid,
        rows: &[Uuid],
    ) -> Result<usize, AppDataError> {
        if rows.is_empty() {
            return Ok(0);
        }
        let viewer = Viewer {
            user_id: user.clone(),
            acting_bot: None,
        };
        let receipt = database_receipt::<EditAccessLevel, _>(
            self.access.as_ref(),
            &viewer,
            DatabaseId::from_uuid(database),
        )
        .await
        .map_err(|error| match error {
            AccessError::Unauthorized | AccessError::UnauthorizedWithMessage(_) => {
                AppDataError::Refused("You cannot change this table.".into())
            }
            AccessError::NotFound(_) => {
                AppDataError::Refused("This database is not available to you.".into())
            }
            other => internal(other),
        })?;
        let op = DatabaseOp::Rows {
            table: TableId::from_uuid(table),
            change: RowsChange::Delete {
                rows: rows.iter().copied().map(RowId::from_uuid).collect(),
            },
        };
        self.databases
            .apply_ops(receipt, viewer, OpBatch::from(vec![op]))
            .await
            .map_err(write_error)?;
        Ok(rows.len())
    }

    async fn can_edit_database(
        &self,
        user: &MacroUserIdStr<'static>,
        database: Uuid,
    ) -> Result<bool, AppDataError> {
        match database_receipt::<EditAccessLevel, _>(
            self.access.as_ref(),
            &viewer(user),
            DatabaseId::from_uuid(database),
        )
        .await
        {
            Ok(_) => Ok(true),
            Err(
                AccessError::Unauthorized
                | AccessError::UnauthorizedWithMessage(_)
                | AccessError::NotFound(_),
            ) => Ok(false),
            Err(other) => Err(internal(other)),
        }
    }

    async fn share_database_with_team(
        &self,
        user: &MacroUserIdStr<'static>,
        database: Uuid,
        level: DataShareLevel,
    ) -> Result<(), DataShareSkip> {
        // Only the database's owner may change its team share; the
        // databases service checks that again against its actual owner.
        let receipt = database_receipt::<OwnerAccessLevel, _>(
            self.access.as_ref(),
            &viewer(user),
            DatabaseId::from_uuid(database),
        )
        .await
        .map_err(|error| match error {
            AccessError::Unauthorized | AccessError::UnauthorizedWithMessage(_) => {
                DataShareSkip::NotOwner
            }
            AccessError::NotFound(_) => DataShareSkip::Unavailable,
            other => {
                tracing::warn!(error = ?other, "database owner access could not be checked");
                DataShareSkip::Failed
            }
        })?;
        self.databases
            .update_share_permissions(
                receipt,
                UpdateSharePermissionRequestV2 {
                    link_share: None,
                    link_share_access_level: None,
                    team_share_access_level: Some(Some(level.access_level())),
                    channel_share_permissions: None,
                },
            )
            .await
            .map(|_| ())
            .map_err(|error| match error {
                DatabaseError::Unauthorized => DataShareSkip::NotOwner,
                DatabaseError::NotFound => DataShareSkip::Unavailable,
                other => {
                    tracing::warn!(error = ?other, "a database could not be shared with the team");
                    DataShareSkip::Failed
                }
            })
    }

    async fn sample_tables(
        &self,
        user: &MacroUserIdStr<'static>,
        tables: &[(Uuid, Uuid)],
        labeled: bool,
    ) -> Result<Vec<TableSample>, AppDataError> {
        let details = self
            .databases
            .database_details(viewer(user))
            .await
            .map_err(write_error)?;
        let mut samples = Vec::with_capacity(tables.len());
        for (database, table) in tables {
            let Some(detail) = details
                .iter()
                .filter(|detail| detail.database.id.as_uuid() == database)
                .flat_map(|detail| &detail.tables)
                .find(|detail| detail.table.id.as_uuid() == table)
            else {
                samples.push(TableSample {
                    database_id: *database,
                    table_id: *table,
                    sql_name: String::new(),
                    columns: Vec::new(),
                    sample_row: None,
                    error: Some("This table is not available to you.".to_owned()),
                });
                continue;
            };
            let sql = format!("SELECT * FROM {} LIMIT 1", detail.sql_name);
            let read = self
                .read_rows(user, *database, &[*table], &sql)
                .await
                .map(|read| read.in_shape(labeled));
            samples.push(sample(*database, *table, detail, read)?);
        }
        Ok(samples)
    }

    async fn rows_with_key(
        &self,
        user: &MacroUserIdStr<'static>,
        database: Uuid,
        table: Uuid,
        column: Uuid,
        key: &CellValue,
    ) -> Result<Vec<Uuid>, AppDataError> {
        let viewer = viewer(user);
        let receipt = database_receipt::<ViewAccessLevel, _>(
            self.access.as_ref(),
            &viewer,
            DatabaseId::from_uuid(database),
        )
        .await
        .map_err(|error| match error {
            AccessError::Unauthorized
            | AccessError::UnauthorizedWithMessage(_)
            | AccessError::NotFound(_) => {
                AppDataError::Refused("This database is not available to you.".into())
            }
            other => internal(other),
        })?;
        let cells = self
            .databases
            .column_cells(
                receipt,
                TableId::from_uuid(table),
                ColumnId::from_uuid(column),
            )
            .await
            .map_err(|error| match error {
                DatabaseError::NotFound => {
                    AppDataError::Refused("The key column is not a column of this table.".into())
                }
                other => write_error(other),
            })?;
        let mut rows: Vec<Uuid> = cells
            .into_iter()
            .filter(|(_, value)| same_key(value, key))
            .map(|(row, _)| *row.as_uuid())
            .collect();
        // Row ids are UUIDv7, so their order is the order rows were added.
        rows.sort_unstable();
        Ok(rows)
    }
}

/// Whether a stored cell holds the upsert key: the same text exactly, or
/// the same number.
fn same_key(stored: &CellValue, key: &CellValue) -> bool {
    match (stored, key) {
        (CellValue::Text(stored), CellValue::Text(key)) => stored == key,
        (CellValue::Number(stored), CellValue::Number(key)) => stored == key,
        _ => false,
    }
}
