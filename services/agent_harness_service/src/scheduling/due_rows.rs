//! The tables `date_column` routines watch, read as each routine's owner
//! through the databases service, so a routine never sees a row its owner
//! can't.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;

use agent_harness::domain::ports::UserTimeZones;
use chrono::{DateTime, NaiveTime, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use databases::domain::catalog::{ColumnEntry, storage_schema_columns};
use databases::domain::models::{ColumnId, DatabaseError, DatabaseId, RowId, TableId, Viewer};
use databases::domain::ports::{DatabaseRowReads, DatabasesService};
use databases::domain::receipt::database_receipt;
use entity_access::domain::models::{AccessError, EntityAccessReceipt, ViewAccessLevel};
use entity_access::domain::ports::EntityAccessService;
use macro_user_id::user_id::MacroUserIdStr;
use models_databases::CellValue;
use models_databases::views::{ViewLayout, ViewQuery, check, eval};
use models_properties::shared::DataType;
use scheduled_action::domain::due_rows::{
    DateColumnTrigger, DueRow, DueRows, DueRowsError, MAX_WATCHED_TABLE_ROWS, WatchedRows,
};
use scheduled_action::domain::event_runs::EventAccessCapability;

#[cfg(test)]
mod test;

/// [`DueRows`] over the databases service and the owner's entity access,
/// placing whole-day dates in the owner's time zone.
pub(crate) struct DatabaseDueRows<Databases, Access, Zones> {
    databases: Arc<Databases>,
    access: Arc<Access>,
    zones: Zones,
}

impl<Databases, Access, Zones> DatabaseDueRows<Databases, Access, Zones> {
    pub(crate) fn new(databases: Arc<Databases>, access: Arc<Access>, zones: Zones) -> Self {
        Self {
            databases,
            access,
            zones,
        }
    }
}

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> DueRowsError {
    DueRowsError::Internal(rootcause::Report::new(error).into_dynamic())
}

fn read_error(error: DatabaseError) -> DueRowsError {
    match error {
        DatabaseError::NotFound => {
            DueRowsError::Refused("the watched table or column no longer exists".to_owned())
        }
        other => internal(other),
    }
}

/// When a cell is due: a date at itself, a range at its start. A date at
/// exactly midnight UTC is a whole day, the way the grid and calendar store
/// one, so it is due at the start of that day in `zone`.
fn due_at(value: &CellValue, zone: Tz) -> Option<DateTime<Utc>> {
    let at = match value {
        CellValue::Date(at) => *at,
        CellValue::DateRange(range) => range.start,
        _ => return None,
    };
    if at.num_seconds_from_midnight() != 0 || at.nanosecond() != 0 {
        return Some(at);
    }
    // A day that starts in a skipped hour starts when the clock resumes.
    let local = at.date_naive().and_time(NaiveTime::MIN);
    zone.from_local_datetime(&local)
        .earliest()
        .or_else(|| {
            zone.from_local_datetime(&(local + chrono::Duration::hours(1)))
                .earliest()
        })
        .map(|start| start.with_timezone(&Utc))
        .or(Some(at))
}

/// The rows of `dates` due at or after `from` that `cells` (each filter
/// column's cells, by row) pass `trigger`'s filter with.
fn matching_rows(
    trigger: &DateColumnTrigger,
    dates: &HashMap<RowId, CellValue>,
    cells: &HashMap<ColumnId, HashMap<RowId, CellValue>>,
    from: DateTime<Utc>,
    zone: Tz,
) -> Vec<DueRow> {
    dates
        .iter()
        .filter_map(|(row, value)| {
            let at = due_at(value, zone)?;
            if at < from {
                return None;
            }
            if let Some(filter) = &trigger.when {
                let row_cells: HashMap<ColumnId, CellValue> = cells
                    .iter()
                    .filter_map(|(column, values)| {
                        values.get(row).map(|value| (*column, value.clone()))
                    })
                    .collect();
                if !eval::matches(filter, &row_cells) {
                    return None;
                }
            }
            Some(DueRow {
                row: row.into_uuid(),
                at,
            })
        })
        .collect()
}

impl<Databases, Access, Zones> DatabaseDueRows<Databases, Access, Zones>
where
    Databases: DatabasesService + DatabaseRowReads,
    Access: EntityAccessService,
    Zones: UserTimeZones,
{
    async fn receipt(
        &self,
        owner: &MacroUserIdStr<'static>,
        trigger: &DateColumnTrigger,
    ) -> Result<EntityAccessReceipt<ViewAccessLevel>, DueRowsError> {
        let viewer = Viewer {
            user_id: owner.clone(),
            acting_bot: None,
        };
        database_receipt::<ViewAccessLevel, _>(
            self.access.as_ref(),
            &viewer,
            DatabaseId::from_uuid(trigger.database_id),
        )
        .await
        .map_err(|error| match error {
            AccessError::Unauthorized
            | AccessError::UnauthorizedWithMessage(_)
            | AccessError::NotFound(_) => DueRowsError::NoAccess,
            other => internal(other),
        })
    }

    async fn check_trigger(
        &self,
        owner: &MacroUserIdStr<'static>,
        trigger: &DateColumnTrigger,
    ) -> Result<(), DueRowsError> {
        let receipt = self.receipt(owner, trigger).await?;
        let detail = self
            .databases
            .get_database(receipt.clone())
            .await
            .map_err(read_error)?;
        let table_id = TableId::from_uuid(trigger.table_id);
        let table = detail
            .tables
            .iter()
            .find(|table| table.table.id == table_id)
            .ok_or_else(|| DueRowsError::Refused("the database has no such table".to_owned()))?;
        let column_id = ColumnId::from_uuid(trigger.column);
        let column = table
            .columns
            .iter()
            .find(|column| column.column.id == column_id)
            .ok_or_else(|| DueRowsError::Refused("the table has no such column".to_owned()))?;
        if !matches!(
            column.definition.definition.data_type,
            DataType::Date | DataType::DateRange
        ) {
            return Err(DueRowsError::Refused(format!(
                "{} is not a date or date range column",
                column.name()
            )));
        }
        // The filter fits the table exactly as a view's filter must.
        let entries: Vec<ColumnEntry> = table
            .columns
            .iter()
            .map(|column| ColumnEntry {
                column: column.column.clone(),
                definition: column.definition.clone(),
                writable: column.writable,
            })
            .collect();
        let query = ViewQuery {
            filter: trigger.when.clone(),
            sort: Vec::new(),
        };
        check(
            &query,
            &ViewLayout::Table {
                columns: Vec::new(),
            },
            &storage_schema_columns(&entries),
        )
        .map_err(|problem| DueRowsError::Refused(problem.to_string()))?;
        let rows = self
            .databases
            .row_count(receipt, table_id)
            .await
            .map_err(read_error)?;
        if rows > MAX_WATCHED_TABLE_ROWS {
            return Err(DueRowsError::Refused(format!(
                "a routine can watch a table of at most {MAX_WATCHED_TABLE_ROWS} rows; this one has {rows}"
            )));
        }
        Ok(())
    }

    async fn read_rows(
        &self,
        owner: &MacroUserIdStr<'static>,
        trigger: &DateColumnTrigger,
        from: DateTime<Utc>,
    ) -> Result<WatchedRows, DueRowsError> {
        let receipt = self.receipt(owner, trigger).await?;
        let table_id = TableId::from_uuid(trigger.table_id);
        let dates = self
            .databases
            .column_cells(
                receipt.clone(),
                table_id,
                ColumnId::from_uuid(trigger.column),
            )
            .await
            .map_err(read_error)?;
        // Each column the filter tests, read once. An empty cell is absent,
        // which the filter reads as empty.
        let mut cells: HashMap<ColumnId, HashMap<RowId, CellValue>> = HashMap::new();
        for condition in trigger.when.iter().flat_map(|group| group.conditions()) {
            if cells.contains_key(&condition.column) {
                continue;
            }
            let values = self
                .databases
                .column_cells(receipt.clone(), table_id, condition.column)
                .await
                .map_err(read_error)?;
            cells.insert(condition.column, values);
        }
        // A routine keeps no zone of its own, so whole days fall in its
        // owner's; UTC when that is unknown.
        let zone = self
            .zones
            .time_zone(owner)
            .await
            .and_then(|name| name.parse::<Tz>().ok())
            .unwrap_or(Tz::UTC);
        Ok(WatchedRows {
            rows: matching_rows(trigger, &dates, &cells, from, zone),
            access: EventAccessCapability::Database(receipt),
        })
    }
}

impl<Databases, Access, Zones> DueRows for DatabaseDueRows<Databases, Access, Zones>
where
    Databases: DatabasesService + DatabaseRowReads,
    Access: EntityAccessService,
    Zones: UserTimeZones,
{
    fn check<'a>(
        &'a self,
        owner: &'a MacroUserIdStr<'static>,
        trigger: &'a DateColumnTrigger,
    ) -> Pin<Box<dyn Future<Output = Result<(), DueRowsError>> + Send + 'a>> {
        Box::pin(self.check_trigger(owner, trigger))
    }

    fn rows<'a>(
        &'a self,
        owner: &'a MacroUserIdStr<'static>,
        trigger: &'a DateColumnTrigger,
        from: DateTime<Utc>,
    ) -> Pin<Box<dyn Future<Output = Result<WatchedRows, DueRowsError>> + Send + 'a>> {
        Box::pin(self.read_rows(owner, trigger, from))
    }
}
