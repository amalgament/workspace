//! [`ListStore`] on workspace databases: each list is an ordinary database,
//! owned by the person who made it and shared with their team for editing,
//! and `prospecting_lists` keeps the app's registry of them. Every column is
//! text, so any provider's value fits.

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, Utc};
use databases::domain::models::{CreateDatabase, DatabaseError, OpBatch, Viewer};
use databases::domain::ports::DatabasesService;
use databases::domain::storage::{DatabaseStorageService, StorageRowsQuery};
use entity_access_db_utils::{AccessLevel, EntityType};
use macro_uuid::Uuid;
use models_databases::{
    CellValue, CellWrite, ColumnChange, ColumnId, ColumnKind, DatabaseId, DatabaseOp, NewColumn,
    RowChange, RowChanges, RowId, RowsChange, TableId,
};
use models_properties::service::property_value::PropertyValue;
use sqlx::PgPool;

use crate::domain::models::{
    Caller, Field, ListId, ListKind, Prospect, ProspectList, ProspectPage, Recipe, RunRecord,
    StoredProspect,
};
use crate::domain::ports::ListStore;

/// Rows written in one batch, under the databases' 10,000-row write limit
/// and its 500-row statements.
const WRITE_ROWS: usize = 500;

/// The most rows read when collecting a list's keys for a refresh.
const KEY_ROWS: usize = 20_000;

/// Why the store failed.
#[derive(Debug, thiserror::Error)]
pub enum ListStoreError {
    /// The databases service refused or failed.
    #[error("database: {0}")]
    Database(String),
    /// MacroDB failed.
    #[error(transparent)]
    Sql(#[from] sqlx::Error),
    /// A stored registry row is not what this code writes.
    #[error("stored prospecting list is malformed: {0}")]
    Malformed(&'static str),
}

impl From<DatabaseError> for ListStoreError {
    fn from(error: DatabaseError) -> Self {
        Self::Database(error.to_string())
    }
}

/// The store.
pub struct PgListStore<Databases, Storage> {
    pool: PgPool,
    databases: std::sync::Arc<Databases>,
    storage: std::sync::Arc<Storage>,
}

impl<Databases, Storage> PgListStore<Databases, Storage> {
    /// Construct at the composition root. One databases service usually
    /// serves as both.
    pub fn new(
        pool: PgPool,
        databases: std::sync::Arc<Databases>,
        storage: std::sync::Arc<Storage>,
    ) -> Self {
        Self {
            pool,
            databases,
            storage,
        }
    }
}

/// A run history row as stored.
struct RunRow {
    run_id: Uuid,
    list_id: Uuid,
    team_id: Uuid,
    action: String,
    status: String,
    added: i32,
    duplicates: i32,
    calls: i32,
    stopped: Option<String>,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
}

impl TryFrom<RunRow> for RunRecord {
    type Error = ListStoreError;
    fn try_from(row: RunRow) -> Result<Self, Self::Error> {
        let count =
            |value: i32, name| u32::try_from(value).map_err(|_| ListStoreError::Malformed(name));
        Ok(Self {
            run_id: row.run_id,
            list_id: ListId(row.list_id),
            team_id: row.team_id,
            action: row
                .action
                .parse()
                .map_err(|_| ListStoreError::Malformed("run action"))?,
            status: row
                .status
                .parse()
                .map_err(|_| ListStoreError::Malformed("run status"))?,
            added: count(row.added, "run added")?,
            duplicates: count(row.duplicates, "run duplicates")?,
            calls: count(row.calls, "run calls")?,
            stopped: row
                .stopped
                .map(|stopped| stopped.parse())
                .transpose()
                .map_err(|_| ListStoreError::Malformed("run stopped"))?,
            // Read from the billing ledger by the service.
            charged_minor: None,
            started_at: row.started_at,
            finished_at: row.finished_at,
        })
    }
}

/// A registry row with its column map.
struct Registered {
    list: ProspectList,
    table_id: TableId,
    columns: BTreeMap<Field, ColumnId>,
}

struct Row {
    id: Uuid,
    team_id: Uuid,
    database_id: Uuid,
    table_id: Uuid,
    name: String,
    kind: String,
    recipe: serde_json::Value,
    columns: serde_json::Value,
    rows: i32,
    created_at: DateTime<Utc>,
    refreshed_at: DateTime<Utc>,
}

impl TryFrom<Row> for Registered {
    type Error = ListStoreError;
    fn try_from(row: Row) -> Result<Self, Self::Error> {
        let kind: ListKind = row
            .kind
            .parse()
            .map_err(|_| ListStoreError::Malformed("kind"))?;
        let recipe: Recipe =
            serde_json::from_value(row.recipe).map_err(|_| ListStoreError::Malformed("recipe"))?;
        let columns: BTreeMap<Field, Uuid> = serde_json::from_value(row.columns)
            .map_err(|_| ListStoreError::Malformed("columns"))?;
        Ok(Self {
            table_id: TableId::from_uuid(row.table_id),
            columns: columns
                .into_iter()
                .map(|(field, id)| (field, ColumnId::from_uuid(id)))
                .collect(),
            list: ProspectList {
                id: ListId(row.id),
                team_id: row.team_id,
                name: row.name,
                kind,
                database_id: row.database_id,
                rows: u32::try_from(row.rows).map_err(|_| ListStoreError::Malformed("rows"))?,
                recipe,
                created_at: row.created_at,
                refreshed_at: row.refreshed_at,
            },
        })
    }
}

fn viewer(caller: &Caller) -> Viewer {
    Viewer {
        user_id: caller.user.clone(),
        acting_bot: None,
    }
}

fn text(value: &PropertyValue) -> Option<String> {
    match value {
        PropertyValue::Str(text) => Some(text.clone()),
        PropertyValue::Link(links) => links.first().cloned(),
        PropertyValue::Num(number) => Some(number.to_string()),
        _ => None,
    }
}

impl<Databases, Storage> PgListStore<Databases, Storage>
where
    Databases: DatabasesService,
    Storage: DatabaseStorageService,
{
    async fn registered(
        &self,
        team_id: Uuid,
        list: ListId,
    ) -> Result<Option<Registered>, ListStoreError> {
        sqlx::query_as!(
            Row,
            r#"SELECT id, team_id, database_id, table_id, name, kind, recipe, columns, rows,
                      created_at, refreshed_at
               FROM prospecting_lists WHERE id = $1 AND team_id = $2"#,
            list.0,
            team_id,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(Registered::try_from)
        .transpose()
    }

    async fn registered_list(&self, list: &ProspectList) -> Result<Registered, ListStoreError> {
        self.registered(list.team_id, list.id)
            .await?
            .ok_or(ListStoreError::Malformed("list is gone"))
    }

    fn prospect(
        columns: &BTreeMap<Field, ColumnId>,
        cells: &std::collections::HashMap<ColumnId, PropertyValue>,
    ) -> Prospect {
        let mut prospect = Prospect::default();
        for (field, column) in columns {
            if let Some(value) = cells.get(column).and_then(text) {
                prospect.set(*field, value);
            }
        }
        prospect
    }
}

impl<Databases, Storage> ListStore for PgListStore<Databases, Storage>
where
    Databases: DatabasesService,
    Storage: DatabaseStorageService,
{
    type Err = ListStoreError;

    async fn team_of(&self, user: &str) -> Result<Option<Uuid>, ListStoreError> {
        Ok(sqlx::query_scalar!(
            "SELECT team_id FROM team_user WHERE user_id = $1 LIMIT 1",
            user,
        )
        .fetch_optional(&self.pool)
        .await?)
    }

    #[tracing::instrument(name = "prospecting.create_list", err, skip_all, fields(team_id = %caller.team_id))]
    async fn create(
        &self,
        caller: &Caller,
        name: &str,
        recipe: &Recipe,
    ) -> Result<ProspectList, ListStoreError> {
        let kind = recipe.kind();
        let database = self
            .databases
            .create_database(CreateDatabase {
                name: name.to_owned(),
                owner_id: caller.user.clone(),
                acting_bot: None,
                first_table: Some(name.to_owned()),
            })
            .await?;
        let tables = self.storage.storage_tables(database.id).await?;
        let table = tables
            .first()
            .ok_or(ListStoreError::Malformed("a new database has a table"))?;
        let title = table
            .columns
            .first()
            .ok_or(ListStoreError::Malformed("a new table has a title column"))?
            .column
            .id;
        let table_id = table.table.id;
        let mut columns = BTreeMap::from([(Field::Name, title)]);
        let mut ops = Vec::new();
        for field in Field::columns(kind)
            .iter()
            .copied()
            .filter(|field| *field != Field::Name)
        {
            let column = ColumnId::from_uuid(Uuid::now_v7());
            columns.insert(field, column);
            ops.push(DatabaseOp::Column {
                table: table_id,
                column,
                change: ColumnChange::Create {
                    definition: NewColumn::New {
                        name: field.label().to_owned(),
                        kind: ColumnKind::Text,
                        options: Vec::new(),
                        infer_type: false,
                    },
                    after: None,
                },
            });
        }
        self.storage
            .apply_storage_ops(database.id, viewer(caller), OpBatch::from(ops))
            .await?;
        let id = ListId(Uuid::now_v7());
        let column_ids: BTreeMap<Field, Uuid> = columns
            .iter()
            .map(|(field, column)| (*field, column.into_uuid()))
            .collect();
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query_as!(
            Row,
            r#"INSERT INTO prospecting_lists
               (id, team_id, database_id, table_id, name, kind, recipe, columns, user_id)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
               RETURNING id, team_id, database_id, table_id, name, kind, recipe, columns, rows,
                         created_at, refreshed_at"#,
            id.0,
            caller.team_id,
            database.id.into_uuid(),
            table_id.into_uuid(),
            name,
            kind.to_string(),
            serde_json::to_value(recipe).map_err(|_| ListStoreError::Malformed("recipe"))?,
            serde_json::to_value(&column_ids).map_err(|_| ListStoreError::Malformed("columns"))?,
            caller.user.as_ref(),
        )
        .fetch_one(&mut *tx)
        .await?;
        // The whole workspace works the list: shared with the team to edit.
        entity_access_db_utils::team_share::upsert_direct(
            &mut *tx,
            &database.id.into_uuid(),
            EntityType::Database,
            caller.team_id,
            AccessLevel::Edit,
        )
        .await?;
        tx.commit().await?;
        Ok(Registered::try_from(row)?.list)
    }

    async fn get(
        &self,
        team_id: Uuid,
        list: ListId,
    ) -> Result<Option<ProspectList>, ListStoreError> {
        Ok(self
            .registered(team_id, list)
            .await?
            .map(|registered| registered.list))
    }

    async fn lists(&self, team_id: Uuid) -> Result<Vec<ProspectList>, ListStoreError> {
        sqlx::query_as!(
            Row,
            r#"SELECT id, team_id, database_id, table_id, name, kind, recipe, columns, rows,
                      created_at, refreshed_at
               FROM prospecting_lists WHERE team_id = $1 ORDER BY created_at DESC LIMIT 500"#,
            team_id,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| Registered::try_from(row).map(|registered| registered.list))
        .collect()
    }

    async fn keys(&self, list: &ProspectList) -> Result<HashSet<String>, ListStoreError> {
        let registered = self.registered_list(list).await?;
        let mut keys = HashSet::new();
        let mut after = None;
        let mut read = 0_usize;
        loop {
            let page = self
                .storage
                .storage_rows(
                    DatabaseId::from_uuid(list.database_id),
                    registered.table_id,
                    StorageRowsQuery {
                        after,
                        ..StorageRowsQuery::default()
                    },
                )
                .await?;
            read += page.rows.len();
            for row in &page.rows {
                if let Some(key) = Self::prospect(&registered.columns, &row.cells).key(list.kind) {
                    keys.insert(key);
                }
            }
            match page.next {
                Some(next) if read < KEY_ROWS => after = Some(next),
                _ => break,
            }
        }
        Ok(keys)
    }

    #[tracing::instrument(name = "prospecting.append", err, skip_all, fields(list_id = %list.id.0, rows = rows.len()))]
    async fn append(
        &self,
        caller: &Caller,
        list: &ProspectList,
        rows: &[Prospect],
    ) -> Result<u32, ListStoreError> {
        let registered = self.registered_list(list).await?;
        let database = DatabaseId::from_uuid(list.database_id);
        for chunk in rows.chunks(WRITE_ROWS) {
            let rows = chunk
                .iter()
                .map(|prospect| {
                    registered
                        .columns
                        .iter()
                        .filter_map(|(field, column)| {
                            prospect.get(*field).map(|value| CellWrite {
                                column: *column,
                                value: CellValue::Text(value.to_owned()),
                            })
                        })
                        .collect()
                })
                .collect();
            self.storage
                .apply_storage_ops(
                    database,
                    viewer(caller),
                    OpBatch::from(vec![DatabaseOp::Rows {
                        table: registered.table_id,
                        change: RowsChange::Insert { rows, ids: None },
                    }]),
                )
                .await?;
        }
        let added = u32::try_from(rows.len()).unwrap_or(u32::MAX);
        Ok(list.rows.saturating_add(added))
    }

    async fn page(
        &self,
        list: &ProspectList,
        after: Option<Uuid>,
        limit: u16,
    ) -> Result<ProspectPage, ListStoreError> {
        let registered = self.registered_list(list).await?;
        let page = self
            .storage
            .storage_rows(
                DatabaseId::from_uuid(list.database_id),
                registered.table_id,
                StorageRowsQuery {
                    after: after.map(RowId::from_uuid),
                    ..StorageRowsQuery::default()
                },
            )
            .await?;
        let limit = usize::from(limit);
        let more = page.rows.len() > limit || page.next.is_some();
        let rows: Vec<StoredProspect> = page
            .rows
            .iter()
            .take(limit)
            .map(|row| StoredProspect {
                row_id: row.row_id.into_uuid(),
                prospect: Self::prospect(&registered.columns, &row.cells),
            })
            .collect();
        let next = if more {
            rows.last().map(|row| row.row_id)
        } else {
            None
        };
        Ok(ProspectPage { rows, next })
    }

    async fn set_fields(
        &self,
        caller: &Caller,
        list: &ProspectList,
        cells: &[(Uuid, Field, String)],
    ) -> Result<(), ListStoreError> {
        let registered = self.registered_list(list).await?;
        let changes: Vec<RowChange> = cells
            .iter()
            .filter_map(|(row, field, value)| {
                Some(RowChange {
                    row: RowId::from_uuid(*row),
                    cells: vec![CellWrite {
                        column: *registered.columns.get(field)?,
                        value: CellValue::Text(value.clone()),
                    }],
                })
            })
            .collect();
        for chunk in changes.chunks(WRITE_ROWS) {
            self.storage
                .apply_storage_ops(
                    DatabaseId::from_uuid(list.database_id),
                    viewer(caller),
                    OpBatch::from(vec![DatabaseOp::Rows {
                        table: registered.table_id,
                        change: RowsChange::Update {
                            changes: RowChanges::PerRow {
                                rows: chunk.to_vec(),
                            },
                        },
                    }]),
                )
                .await?;
        }
        Ok(())
    }

    async fn touch(
        &self,
        list: &ProspectList,
        rows: u32,
        at: DateTime<Utc>,
    ) -> Result<(), ListStoreError> {
        sqlx::query!(
            "UPDATE prospecting_lists SET rows = $3, refreshed_at = $4 WHERE id = $1 AND team_id = $2",
            list.id.0,
            list.team_id,
            i32::try_from(rows).unwrap_or(i32::MAX),
            at,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn start_run(&self, user: &str, run: &RunRecord) -> Result<bool, ListStoreError> {
        // A run that failed before spending may be started again under the
        // same id; any other existing run is left alone.
        let started = sqlx::query_scalar!(
            r#"INSERT INTO prospecting_runs
               (run_id, list_id, team_id, user_id, action, status, started_at)
               VALUES ($1, $2, $3, $4, $5, 'running', $6)
               ON CONFLICT (run_id) DO UPDATE
                 SET list_id = EXCLUDED.list_id, user_id = EXCLUDED.user_id,
                     action = EXCLUDED.action, status = 'running',
                     started_at = EXCLUDED.started_at, finished_at = NULL
                 WHERE prospecting_runs.status = 'failed'
                   AND prospecting_runs.team_id = EXCLUDED.team_id
                   AND prospecting_runs.user_id = EXCLUDED.user_id
               RETURNING run_id"#,
            run.run_id,
            run.list_id.0,
            run.team_id,
            user,
            run.action.to_string(),
            run.started_at,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(started.is_some())
    }

    async fn update_run(&self, run: &RunRecord) -> Result<(), ListStoreError> {
        let count = |value: u32| i32::try_from(value).unwrap_or(i32::MAX);
        sqlx::query!(
            r#"UPDATE prospecting_runs
               SET status = $3, added = $4, duplicates = $5, calls = $6, stopped = $7,
                   finished_at = $8
               WHERE run_id = $1 AND team_id = $2"#,
            run.run_id,
            run.team_id,
            run.status.to_string(),
            count(run.added),
            count(run.duplicates),
            count(run.calls),
            run.stopped.map(|stopped| stopped.to_string()),
            run.finished_at,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn run(
        &self,
        team_id: Uuid,
        user: &str,
        run_id: Uuid,
    ) -> Result<Option<RunRecord>, ListStoreError> {
        sqlx::query_as!(
            RunRow,
            r#"SELECT run_id, list_id, team_id, action, status, added, duplicates, calls, stopped,
                      started_at, finished_at
               FROM prospecting_runs WHERE run_id = $1 AND team_id = $2 AND user_id = $3"#,
            run_id,
            team_id,
            user,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(RunRecord::try_from)
        .transpose()
    }

    async fn runs(
        &self,
        team_id: Uuid,
        list: Option<ListId>,
        limit: u16,
    ) -> Result<Vec<RunRecord>, ListStoreError> {
        sqlx::query_as!(
            RunRow,
            r#"SELECT run_id, list_id, team_id, action, status, added, duplicates, calls, stopped,
                      started_at, finished_at
               FROM prospecting_runs
               WHERE team_id = $1 AND ($2::uuid IS NULL OR list_id = $2)
               ORDER BY started_at DESC
               LIMIT $3"#,
            team_id,
            list.map(|list| list.0),
            i64::from(limit),
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(RunRecord::try_from)
        .collect()
    }
}
