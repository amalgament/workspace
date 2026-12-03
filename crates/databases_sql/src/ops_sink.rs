//! The engine's ops sink on the server: a statement's ops are applied by the
//! databases service under the edit receipt minted for its database.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, PoisonError};

use database_sql::run::OpsSink;
use databases::domain::models::{
    DatabaseError, DatabaseId, OpBatch, TableId, TableVersion, Viewer,
};
use databases::domain::ports::DatabasesService;
use entity_access::domain::models::{EditAccessLevel, EntityAccessReceipt};
use models_databases::{DatabaseOp, OpResult, RowId, RowsChange};

/// Applies a statement's writes as `viewer`, keeping the table versions
/// they produced.
pub(crate) struct ReceiptOpsSink<'statement, Databases> {
    pub(crate) databases: &'statement Databases,
    /// The database the statement writes and the edit receipt minted for it
    /// before the statement ran; `None` for a read.
    pub(crate) receipt: Option<(DatabaseId, EntityAccessReceipt<EditAccessLevel>)>,
    pub(crate) viewer: &'statement Viewer,
    /// Version guards applied atomically with the statement write.
    pub(crate) base_versions: &'statement HashMap<TableId, TableVersion>,
    pub(crate) versions: Mutex<HashMap<TableId, TableVersion>>,
    /// For a delete a person approved: the exact rows it may remove. Any
    /// other batch is refused before anything is applied.
    pub(crate) expected_deletes: Option<&'statement BTreeSet<RowId>>,
}

/// Records a statement's row deletes and applies nothing: the first batch
/// stops the run with [`ReceiptWriteError::Previewed`].
#[derive(Default)]
pub(crate) struct PreviewOpsSink {
    rows: Mutex<Vec<RowId>>,
}

impl PreviewOpsSink {
    /// The rows the statement's batches would delete.
    pub(crate) fn rows(&self) -> Vec<RowId> {
        self.rows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl OpsSink for PreviewOpsSink {
    type Error = ReceiptWriteError;

    async fn apply(
        &self,
        _database: DatabaseId,
        ops: Vec<DatabaseOp>,
    ) -> Result<Vec<OpResult>, Self::Error> {
        let mut rows = self.rows.lock().unwrap_or_else(PoisonError::into_inner);
        for op in ops {
            if let DatabaseOp::Rows {
                change: RowsChange::Delete { rows: deleted },
                ..
            } = op
            {
                rows.extend(deleted);
            }
        }
        Err(ReceiptWriteError::Previewed)
    }
}

/// Whether `ops` delete exactly `expected`, and nothing else.
fn deletes_exactly(ops: &[DatabaseOp], expected: &BTreeSet<RowId>) -> bool {
    let mut deleted = BTreeSet::new();
    for op in ops {
        match op {
            DatabaseOp::Rows {
                change: RowsChange::Delete { rows },
                ..
            } => deleted.extend(rows.iter().copied()),
            _ => return false,
        }
    }
    deleted == *expected
}

/// Why a statement's ops did not land.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ReceiptWriteError {
    /// The engine wrote a database the statement was not authorized for.
    #[error("the statement was not authorized to write database {database}")]
    UnauthorizedDatabase {
        /// The database written.
        database: DatabaseId,
    },
    /// A delete preview stopped the run before anything was applied.
    #[error("the delete was previewed, not applied")]
    Previewed,
    /// An approved delete's batch removes other rows than the approved ones.
    #[error("the delete would remove other rows than the approved ones")]
    DeleteRowsChanged,
    /// The databases service refused or failed the ops.
    #[error(transparent)]
    Database(#[from] DatabaseError),
}

impl<Databases> OpsSink for ReceiptOpsSink<'_, Databases>
where
    Databases: DatabasesService,
{
    type Error = ReceiptWriteError;

    async fn apply(
        &self,
        database: DatabaseId,
        ops: Vec<DatabaseOp>,
    ) -> Result<Vec<OpResult>, Self::Error> {
        let receipt = match &self.receipt {
            Some((authorized, receipt)) if *authorized == database => receipt.clone(),
            _ => return Err(ReceiptWriteError::UnauthorizedDatabase { database }),
        };
        if let Some(expected) = self.expected_deletes
            && !deletes_exactly(&ops, expected)
        {
            return Err(ReceiptWriteError::DeleteRowsChanged);
        }
        let tables: Vec<Option<TableId>> = ops.iter().map(DatabaseOp::table).collect();
        let results = self
            .databases
            .apply_ops(
                receipt,
                self.viewer.clone(),
                OpBatch {
                    base_versions: self
                        .base_versions
                        .iter()
                        .filter(|(table, _)| tables.contains(&Some(**table)))
                        .map(|(table, version)| (*table, *version))
                        .collect(),
                    ops,
                },
            )
            .await?;
        // The lock only guards single inserts, so a poisoned map is still whole.
        let mut versions = self.versions.lock().unwrap_or_else(PoisonError::into_inner);
        for (table, result) in tables.into_iter().zip(&results) {
            if let (Some(table), Some(version)) = (table, result.table_version()) {
                versions.insert(table, version);
            }
        }
        Ok(results)
    }
}
