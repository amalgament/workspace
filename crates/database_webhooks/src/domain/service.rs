//! The webhooks service: every decision beyond the receipt its caller
//! minted, over its ports.

#[cfg(test)]
mod test;

use databases::domain::models::{DatabaseError, Viewer};
use databases::domain::ports::CreatorAccess;
use entity_access::domain::models::{
    EditAccessLevel, EntityAccessReceipt, EntityType, RequiredPermission,
};
use macro_user_id::user_id::MacroUserIdStr;
use models_databases::{CellValue, CellWrite, ColumnId, ColumnKind, DatabaseId, RowId, TableId};
use serde_json::Value;

use crate::domain::mapping::{WebhookColumn, rows_from_payload};
use crate::domain::models::{
    CreatedWebhook, DatabaseWebhook, DatabaseWebhookError, Delivery, NewWebhook, PayloadProblem,
    WebhookId,
};
use crate::domain::ports::{
    DatabaseWebhooksRepo, DatabaseWebhooksService, DeliveryEvents, KeyLock, WebhookTables,
};
use crate::domain::token;

/// Webhook rows one database may take a UTC day.
pub const MAX_ROWS_PER_DAY: i64 = 50_000;

/// The webhooks service over its ports.
#[derive(Debug, Clone)]
pub struct DatabaseWebhooksServiceImpl<Repository, Tables, Access, Events> {
    repository: Repository,
    tables: Tables,
    access: Access,
    events: Events,
}

impl<Repository, Tables, Access, Events>
    DatabaseWebhooksServiceImpl<Repository, Tables, Access, Events>
{
    /// A service from its ports.
    pub fn new(repository: Repository, tables: Tables, access: Access, events: Events) -> Self {
        Self {
            repository,
            tables,
            access,
            events,
        }
    }
}

/// The database a receipt was minted for.
fn receipt_database_id<Level: RequiredPermission>(
    receipt: &EntityAccessReceipt<Level>,
) -> Result<DatabaseId, DatabaseWebhookError> {
    let entity = receipt.entity();
    if entity.entity_type != EntityType::Database {
        return Err(DatabaseWebhookError::NotFound);
    }
    entity
        .entity_id
        .parse()
        .map_err(|_| DatabaseWebhookError::NotFound)
}

fn database_error(error: DatabaseError) -> DatabaseWebhookError {
    match error {
        DatabaseError::NotFound => DatabaseWebhookError::NotFound,
        other => DatabaseWebhookError::Database(other),
    }
}

/// A cell the databases service refused, as the payload's problem: its row
/// when the payload sent several, and its column by name.
fn refused_cell(
    error: DatabaseError,
    columns: &[WebhookColumn],
    several_rows: bool,
) -> DatabaseWebhookError {
    let DatabaseError::InvalidOp(refusal) = error else {
        return database_error(error);
    };
    let field = refusal.column.and_then(|refused| {
        columns
            .iter()
            .find(|column| column.id == refused)
            .map(|column| column.name.clone())
    });
    DatabaseWebhookError::InvalidPayload(vec![PayloadProblem {
        row: refusal.row.filter(|_| several_rows),
        field,
        message: refusal.reason,
    }])
}

/// Longest text key a keyed delivery matches on, in bytes.
pub const MAX_KEY_BYTES: usize = 1024;

/// The key of each row of a keyed delivery, as one stable string per row:
/// text (not blank) or a number, never repeated within the delivery.
fn row_keys(
    columns: &[WebhookColumn],
    rows: &[Vec<CellWrite>],
    key: ColumnId,
    several_rows: bool,
) -> Result<Vec<String>, DatabaseWebhookError> {
    let problem = |row: Option<usize>, field: Option<String>, message: String| {
        DatabaseWebhookError::InvalidPayload(vec![PayloadProblem {
            row,
            field,
            message,
        }])
    };
    let column = columns
        .iter()
        .find(|column| column.id == key)
        .ok_or_else(|| {
            problem(
                None,
                None,
                "the key column is not a column of this table".to_owned(),
            )
        })?;
    if !matches!(column.kind, Some(ColumnKind::Text | ColumnKind::Number)) {
        return Err(problem(
            None,
            Some(column.name.clone()),
            "the key column must be a text or number column".to_owned(),
        ));
    }
    let mut keys: Vec<String> = Vec::with_capacity(rows.len());
    for (index, cells) in rows.iter().enumerate() {
        let row = several_rows.then_some(index);
        let text = match cells
            .iter()
            .find(|cell| cell.column == key)
            .map(|cell| &cell.value)
        {
            Some(CellValue::Text(text))
                if !text.trim().is_empty() && text.len() <= MAX_KEY_BYTES =>
            {
                format!("t:{text}")
            }
            Some(CellValue::Number(number)) if number.is_finite() => format!("n:{number}"),
            _ => {
                return Err(problem(
                    row,
                    Some(column.name.clone()),
                    format!(
                        "every row needs a value for the key column (text up to {MAX_KEY_BYTES} bytes, or a number)"
                    ),
                ));
            }
        };
        if keys.contains(&text) {
            return Err(problem(
                row,
                Some(column.name.clone()),
                "two rows of this delivery have the same key".to_owned(),
            ));
        }
        keys.push(text);
    }
    Ok(keys)
}

/// A stored cell's key string, as [`row_keys`] writes it.
fn stored_key(value: &CellValue) -> Option<String> {
    match value {
        CellValue::Text(text) => Some(format!("t:{text}")),
        CellValue::Number(number) => Some(format!("n:{number}")),
        _ => None,
    }
}

impl<Repository, Tables, Access, Events>
    DatabaseWebhooksServiceImpl<Repository, Tables, Access, Events>
where
    Tables: WebhookTables,
{
    /// The receipt's database, once it is known to have the table.
    async fn database_with_table(
        &self,
        receipt: &EntityAccessReceipt<EditAccessLevel>,
        table_id: TableId,
    ) -> Result<DatabaseId, DatabaseWebhookError> {
        let database_id = receipt_database_id(receipt)?;
        self.tables
            .table_columns(database_id, table_id)
            .await
            .map_err(database_error)?
            .ok_or(DatabaseWebhookError::NotFound)?;
        Ok(database_id)
    }
}

impl<Repository, Tables, Access, Events> DatabaseWebhooksService
    for DatabaseWebhooksServiceImpl<Repository, Tables, Access, Events>
where
    Repository: DatabaseWebhooksRepo,
    Tables: WebhookTables,
    Access: CreatorAccess,
    Events: DeliveryEvents,
{
    #[tracing::instrument(skip(self, receipt), err)]
    async fn create_webhook(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        table_id: TableId,
    ) -> Result<CreatedWebhook, DatabaseWebhookError> {
        let Some(creator) = receipt.acting_user_id() else {
            return Err(DatabaseWebhookError::Forbidden(
                "only a signed-in person can create a webhook",
            ));
        };
        let database_id = self.database_with_table(&receipt, table_id).await?;
        let token = token::generate();
        let webhook = self
            .repository
            .insert_webhook(NewWebhook {
                id: macro_uuid::generate_uuid_v7(),
                database_id,
                table_id,
                created_by: creator.to_string(),
                token_hash: token::hash(&token),
                token_prefix: token::prefix(&token),
            })
            .await
            .map_err(DatabaseWebhookError::Repository)?;
        Ok(CreatedWebhook { webhook, token })
    }

    #[tracing::instrument(skip(self, receipt), err)]
    async fn check_table(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        table_id: TableId,
    ) -> Result<(), DatabaseWebhookError> {
        self.database_with_table(&receipt, table_id).await?;
        Ok(())
    }

    #[tracing::instrument(skip(self, receipt), err)]
    async fn list_webhooks(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
    ) -> Result<Vec<DatabaseWebhook>, DatabaseWebhookError> {
        let database_id = receipt_database_id(&receipt)?;
        self.repository
            .database_webhooks(database_id)
            .await
            .map_err(DatabaseWebhookError::Repository)
    }

    #[tracing::instrument(skip(self, receipt), err)]
    async fn delete_webhook(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        webhook_id: WebhookId,
    ) -> Result<(), DatabaseWebhookError> {
        let database_id = receipt_database_id(&receipt)?;
        let deleted = self
            .repository
            .delete_webhook(database_id, webhook_id)
            .await
            .map_err(DatabaseWebhookError::Repository)?;
        if deleted {
            Ok(())
        } else {
            Err(DatabaseWebhookError::NotFound)
        }
    }

    #[tracing::instrument(skip_all, fields(keyed = key.is_some()), err)]
    async fn deliver(
        &self,
        token: &str,
        payload: &Value,
        key: Option<ColumnId>,
    ) -> Result<Delivery, DatabaseWebhookError> {
        let webhook = self
            .repository
            .webhook_by_token_hash(token::hash(token))
            .await
            .map_err(DatabaseWebhookError::Repository)?
            .ok_or(DatabaseWebhookError::NotFound)?;
        let creator = MacroUserIdStr::try_from(webhook.created_by.clone()).map_err(|error| {
            DatabaseWebhookError::Repository(rootcause::report!(
                "stored webhook creator is not a user id: {error}"
            ))
        })?;
        let receipt = self
            .access
            .edit_receipt(&creator, webhook.database_id)
            .await
            .map_err(DatabaseWebhookError::Repository)?
            .ok_or(DatabaseWebhookError::Forbidden(
                "the webhook's creator can no longer edit this database",
            ))?;
        let columns = self
            .tables
            .table_columns(webhook.database_id, webhook.table_id)
            .await
            .map_err(database_error)?
            .ok_or(DatabaseWebhookError::NotFound)?;
        let rows =
            rows_from_payload(&columns, payload).map_err(DatabaseWebhookError::InvalidPayload)?;
        let keys = key
            .map(|key| row_keys(&columns, &rows, key, payload.is_array()))
            .transpose()?;
        // Webhook rows are free imports; a database only takes so many a day.
        let day = chrono::Utc::now().date_naive();
        let count = i64::try_from(rows.len()).unwrap_or(i64::MAX);
        if !self
            .repository
            .take_rows(webhook.database_id, day, count, MAX_ROWS_PER_DAY)
            .await
            .map_err(DatabaseWebhookError::Repository)?
        {
            return Err(DatabaseWebhookError::DailyLimit {
                cap: MAX_ROWS_PER_DAY,
            });
        }
        let viewer = Viewer {
            user_id: creator,
            acting_bot: None,
        };
        let written = match (key, keys) {
            (Some(key), Some(keys)) => {
                self.upsert(&webhook, receipt, viewer, key, rows, keys)
                    .await
            }
            _ => self
                .tables
                .insert_rows(receipt, viewer, webhook.table_id, rows)
                .await
                .map(|rows| (rows, Vec::new())),
        };
        let (rows, updated) = match written {
            Ok(written) => written,
            Err(error) => {
                // Nothing was written, so nothing counts.
                if let Err(report) = self
                    .repository
                    .return_rows(webhook.database_id, day, count)
                    .await
                {
                    tracing::warn!(error = ?report, "could not give back webhook rows");
                }
                return Err(refused_cell(error, &columns, payload.is_array()));
            }
        };
        let delivery = Delivery {
            database_id: webhook.database_id,
            table_id: webhook.table_id,
            rows,
            updated,
        };
        // Routines run on added rows; a keyed delivery that only changed
        // rows adds none.
        if !delivery.rows.is_empty() {
            self.events.rows_added(webhook.id, &delivery);
        }
        Ok(delivery)
    }
}

impl<Repository, Tables, Access, Events>
    DatabaseWebhooksServiceImpl<Repository, Tables, Access, Events>
where
    Repository: DatabaseWebhooksRepo,
    Tables: WebhookTables,
{
    /// Change the rows whose key column already holds a delivered key and
    /// add the rest, in one batch, while the keys' locks are held.
    async fn upsert(
        &self,
        webhook: &DatabaseWebhook,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        viewer: Viewer,
        key: ColumnId,
        rows: Vec<Vec<CellWrite>>,
        keys: Vec<String>,
    ) -> Result<(Vec<RowId>, Vec<RowId>), DatabaseError> {
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        let lock = self
            .repository
            .lock_keys(webhook.table_id, &sorted)
            .await
            .map_err(DatabaseError::Repo)?;
        let written = async {
            let mut existing: Vec<(RowId, String)> = self
                .tables
                .key_cells(webhook.database_id, webhook.table_id, key)
                .await?
                .into_iter()
                .filter_map(|(row, value)| Some((row, stored_key(&value)?)))
                .collect();
            // Row ids are UUIDv7: the oldest row with a key is the one kept.
            existing.sort_unstable_by_key(|(row, _)| *row.as_uuid());
            let mut inserts = Vec::new();
            let mut updates = Vec::new();
            for (cells, key) in rows.into_iter().zip(&keys) {
                match existing.iter().find(|(_, stored)| stored == key) {
                    Some((row, _)) => updates.push((*row, cells)),
                    None => inserts.push(cells),
                }
            }
            let updated: Vec<RowId> = updates.iter().map(|(row, _)| *row).collect();
            let inserted = self
                .tables
                .upsert_rows(receipt, viewer, webhook.table_id, inserts, updates)
                .await?;
            Ok((inserted, updated))
        }
        .await;
        lock.release().await;
        written
    }
}
