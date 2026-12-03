//! The `date_column` trigger: a routine that runs when rows' dates arrive.
//!
//! The scheduler keeps how far it has handed rows out (`DueBoundary`, the
//! date and row id of the last row handed out) on the routine's row. A run
//! claims the window after it, up to now and at most
//! [`MAX_ROW_IDS_PER_RUN`] rows, and advances the boundary in the
//! transaction that claims the run, fenced by the run's claim token and the
//! configuration revision, so no window is handed out twice. A row edited to
//! a date already handed out does not fire; a row moved later fires again
//! once its new date arrives.

use std::pin::Pin;

use chrono::{DateTime, Duration, Utc};
use macro_user_id::user_id::MacroUserIdStr;
use macro_uuid::Uuid;
use models_databases::views::FilterGroup;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::event_runs::EventAccessCapability;
use super::event_trigger::MAX_ROW_IDS_PER_RUN;

#[cfg(test)]
mod test;

/// How long a routine waits before looking again when no row is due
/// sooner: a row added or moved without an event is still found.
pub const RECHECK_AFTER: Duration = Duration::minutes(5);

/// Most rows a table a routine watches may hold: each check reads the
/// table's dates whole.
pub const MAX_WATCHED_TABLE_ROWS: u64 = 20_000;

/// The table, its date column and which of its rows a routine watches, as
/// [`super::event_trigger::ActionTrigger::DateColumn`] carries it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DateColumnTrigger {
    /// The database.
    pub database_id: Uuid,
    /// The table of the database.
    pub table_id: Uuid,
    /// A Date or DateRange column of the table; a range is due at its start.
    pub column: Uuid,
    /// Only rows this view filter keeps, such as Status is Scheduled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<FilterGroup>,
}

/// How far a routine has handed rows out: every row whose date and id come
/// at or before it was handed out, or was due before the routine watched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DueBoundary {
    pub at: DateTime<Utc>,
    pub row: Uuid,
}

impl DueBoundary {
    /// Everything due at `at` or before, whatever its row.
    pub fn through(at: DateTime<Utc>) -> Self {
        Self {
            at,
            row: Uuid::max(),
        }
    }

    fn passed_by(&self, row: &DueRow) -> bool {
        (row.at, row.row) <= (self.at, self.row)
    }
}

/// A row of the watched table that matches the trigger, and its date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DueRow {
    pub row: Uuid,
    pub at: DateTime<Utc>,
}

/// What one check of a routine found: the rows to hand out now, the
/// boundary to store, and when to look again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueWindow {
    /// The rows due, by date then id; empty when none is.
    pub rows: Vec<Uuid>,
    /// Rows due beyond those listed, handed out by the next run.
    pub more_rows: u64,
    /// The boundary after this window.
    pub through: DueBoundary,
    /// When the routine looks again.
    pub next_run_at: DateTime<Utc>,
}

/// The window after `after` up to `now`, from `rows` (any order; rows at or
/// before `after` are skipped). At most [`MAX_ROW_IDS_PER_RUN`] rows are
/// handed out: past them the window ends at the last one handed out and the
/// routine looks again at once. Otherwise it ends at `now`, and the routine
/// looks again at the next row's date, or [`RECHECK_AFTER`] from now if that
/// is sooner.
pub fn due_window(after: DueBoundary, now: DateTime<Utc>, mut rows: Vec<DueRow>) -> DueWindow {
    rows.retain(|row| !after.passed_by(row));
    rows.sort_by_key(|row| (row.at, row.row));
    let due = rows.iter().take_while(|row| row.at <= now).count();
    if due > MAX_ROW_IDS_PER_RUN {
        let handed: Vec<DueRow> = rows.iter().take(MAX_ROW_IDS_PER_RUN).copied().collect();
        let through = handed.last().map_or(after, |last| DueBoundary {
            at: last.at,
            row: last.row,
        });
        return DueWindow {
            rows: handed.iter().map(|row| row.row).collect(),
            more_rows: (due - MAX_ROW_IDS_PER_RUN) as u64,
            through,
            next_run_at: now,
        };
    }
    let next_due = rows.get(due).map(|row| row.at);
    let recheck = now + RECHECK_AFTER;
    DueWindow {
        rows: rows.iter().take(due).map(|row| row.row).collect(),
        more_rows: 0,
        through: DueBoundary::through(now),
        next_run_at: next_due.map_or(recheck, |at| at.min(recheck)),
    }
}

/// The rows of a watched table as its owner can see them.
pub struct WatchedRows {
    /// Every row the trigger keeps whose date is at or after the asked
    /// time, with its date.
    pub rows: Vec<DueRow>,
    /// The owner's access to the database, for the run.
    pub access: EventAccessCapability,
}

/// Why a `date_column` trigger can't watch its table.
#[derive(Debug, thiserror::Error)]
pub enum DueRowsError {
    /// The trigger names a table, column or filter that doesn't fit, or a
    /// table too large to watch; the message says which.
    #[error("{0}")]
    Refused(String),
    /// The owner can't see the database.
    #[error("you can't see this database")]
    NoAccess,
    /// The rows could not be read.
    #[error("{0}")]
    Internal(rootcause::Report),
}

impl From<rootcause::Report> for DueRowsError {
    fn from(report: rootcause::Report) -> Self {
        Self::Internal(report)
    }
}

/// Reads a watched table as the routine's owner, so a routine never sees a
/// row its owner can't. Object-safe (boxed futures) so a host wires it
/// optionally.
pub trait DueRows: Send + Sync + 'static {
    /// Whether `owner` may watch the table as `trigger` says: the column is
    /// a Date or DateRange column of the table, the filter fits the table as
    /// a view's would, and the table holds at most
    /// [`MAX_WATCHED_TABLE_ROWS`] rows.
    fn check<'a>(
        &'a self,
        owner: &'a MacroUserIdStr<'static>,
        trigger: &'a DateColumnTrigger,
    ) -> Pin<Box<dyn Future<Output = Result<(), DueRowsError>> + Send + 'a>>;

    /// The rows `trigger` keeps whose date is at or after `from`, as
    /// `owner` sees them.
    fn rows<'a>(
        &'a self,
        owner: &'a MacroUserIdStr<'static>,
        trigger: &'a DateColumnTrigger,
        from: DateTime<Utc>,
    ) -> Pin<Box<dyn Future<Output = Result<WatchedRows, DueRowsError>> + Send + 'a>>;
}

/// A scheduled check of a `date_column` routine that found no row due: it
/// only moved its next check, and nothing ran.
#[derive(Debug, thiserror::Error)]
#[error("no row of the watched table is due")]
pub struct NoRowsDue;

/// A host without databases: no routine may watch a table.
pub struct NoDueRows;

const NO_DUE_ROWS: &str = "routines can't watch database dates here";

impl DueRows for NoDueRows {
    fn check<'a>(
        &'a self,
        _: &'a MacroUserIdStr<'static>,
        _: &'a DateColumnTrigger,
    ) -> Pin<Box<dyn Future<Output = Result<(), DueRowsError>> + Send + 'a>> {
        Box::pin(async { Err(DueRowsError::Refused(NO_DUE_ROWS.to_owned())) })
    }

    fn rows<'a>(
        &'a self,
        _: &'a MacroUserIdStr<'static>,
        _: &'a DateColumnTrigger,
        _: DateTime<Utc>,
    ) -> Pin<Box<dyn Future<Output = Result<WatchedRows, DueRowsError>> + Send + 'a>> {
        Box::pin(async { Err(DueRowsError::Refused(NO_DUE_ROWS.to_owned())) })
    }
}
