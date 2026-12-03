//! What the webhooks service needs, and what it offers.

use databases::domain::models::{DatabaseError, Viewer};
use entity_access::domain::models::{EditAccessLevel, EntityAccessReceipt};
use models_databases::{CellValue, CellWrite, ColumnId, DatabaseId, RowId, TableId};
use serde_json::Value;

use crate::domain::mapping::WebhookColumn;
use crate::domain::models::{
    CreatedWebhook, DatabaseWebhook, DatabaseWebhookError, Delivery, NewWebhook, WebhookId,
};

/// Where a delivery is announced, so routines can run when rows arrive.
pub trait DeliveryEvents: Send + Sync + 'static {
    /// Announce that `webhook` added the delivery's rows. Best effort: the
    /// rows are already written, so a failure is logged, not returned.
    fn rows_added(&self, webhook: WebhookId, delivery: &Delivery);
}

/// The webhooks domain service.
pub trait DatabaseWebhooksService: Send + Sync + 'static {
    /// Create a webhook that inserts rows into one of the receipt's
    /// database's tables, acting with the creator's access.
    fn create_webhook(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        table_id: TableId,
    ) -> impl Future<Output = Result<CreatedWebhook, DatabaseWebhookError>> + Send;

    /// Check that a webhook could be created on the table: the receipt's
    /// database has it. Mints nothing; creating stays a person's action.
    fn check_table(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        table_id: TableId,
    ) -> impl Future<Output = Result<(), DatabaseWebhookError>> + Send;

    /// The receipt's database's webhooks, oldest first.
    fn list_webhooks(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
    ) -> impl Future<Output = Result<Vec<DatabaseWebhook>, DatabaseWebhookError>> + Send;

    /// Delete one of the receipt's database's webhooks; its URL stops
    /// working.
    fn delete_webhook(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        webhook_id: WebhookId,
    ) -> impl Future<Output = Result<(), DatabaseWebhookError>> + Send;

    /// Insert the payload's rows through the webhook the token names. The
    /// token is the whole credential; the write acts as the webhook's
    /// creator, so it stops when they can no longer edit the database.
    /// With `key`, each row is an upsert by that column: the row holding
    /// its value is changed, or it is added when none does, so a retried
    /// delivery never adds a duplicate.
    fn deliver(
        &self,
        token: &str,
        payload: &Value,
        key: Option<ColumnId>,
    ) -> impl Future<Output = Result<Delivery, DatabaseWebhookError>> + Send;
}

/// A held lock on a delivery's keys; `release` lets the next holder in,
/// and dropping it unreleased lets them in soon after.
pub trait KeyLock: Send {
    /// Let the next holder in.
    fn release(self) -> impl Future<Output = ()> + Send;
}

/// Where webhooks are kept.
pub trait DatabaseWebhooksRepo: Send + Sync + 'static {
    /// The lock [`Self::lock_keys`] hands out.
    type KeyLock: KeyLock;

    /// Wait for, then hold, the locks on `keys` of `table`, so two keyed
    /// deliveries of the same key never both add a row. Across processes
    /// that share the database.
    fn lock_keys(
        &self,
        table: TableId,
        keys: &[String],
    ) -> impl Future<Output = Result<Self::KeyLock, rootcause::Report>> + Send;

    /// Store a new webhook.
    fn insert_webhook(
        &self,
        webhook: NewWebhook,
    ) -> impl Future<Output = Result<DatabaseWebhook, rootcause::Report>> + Send;

    /// A database's webhooks, oldest first.
    fn database_webhooks(
        &self,
        database_id: DatabaseId,
    ) -> impl Future<Output = Result<Vec<DatabaseWebhook>, rootcause::Report>> + Send;

    /// Delete a webhook of the database; whether there was one.
    fn delete_webhook(
        &self,
        database_id: DatabaseId,
        webhook_id: WebhookId,
    ) -> impl Future<Output = Result<bool, rootcause::Report>> + Send;

    /// Count `rows` webhook rows for `database` on `day` when the day's
    /// total stays within `cap`; false (and nothing counted) past it.
    fn take_rows(
        &self,
        database: DatabaseId,
        day: chrono::NaiveDate,
        rows: i64,
        cap: i64,
    ) -> impl Future<Output = Result<bool, rootcause::Report>> + Send;

    /// Give back rows counted for a delivery that then wrote nothing.
    fn return_rows(
        &self,
        database: DatabaseId,
        day: chrono::NaiveDate,
        rows: i64,
    ) -> impl Future<Output = Result<(), rootcause::Report>> + Send;

    /// The webhook whose token hashes to `token_hash`.
    fn webhook_by_token_hash(
        &self,
        token_hash: [u8; 32],
    ) -> impl Future<Output = Result<Option<DatabaseWebhook>, rootcause::Report>> + Send;
}

/// The tables webhooks write, through the databases service.
pub trait WebhookTables: Send + Sync + 'static {
    /// The table's columns, in display order; `None` when the database is
    /// gone or trashed or has no such table.
    fn table_columns(
        &self,
        database_id: DatabaseId,
        table_id: TableId,
    ) -> impl Future<Output = Result<Option<Vec<WebhookColumn>>, DatabaseError>> + Send;

    /// One column's nonempty cells across the table, by row.
    fn key_cells(
        &self,
        database_id: DatabaseId,
        table_id: TableId,
        column: ColumnId,
    ) -> impl Future<Output = Result<std::collections::HashMap<RowId, CellValue>, DatabaseError>> + Send;

    /// Insert `inserts` and change `updates` in one batch, as `viewer`;
    /// the new rows' ids in order.
    fn upsert_rows(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        viewer: Viewer,
        table_id: TableId,
        inserts: Vec<Vec<CellWrite>>,
        updates: Vec<(RowId, Vec<CellWrite>)>,
    ) -> impl Future<Output = Result<Vec<RowId>, DatabaseError>> + Send;

    /// Insert rows, as an ordinary insert by `viewer`; the new rows' ids in
    /// order.
    fn insert_rows(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        viewer: Viewer,
        table_id: TableId,
        rows: Vec<Vec<CellWrite>>,
    ) -> impl Future<Output = Result<Vec<RowId>, DatabaseError>> + Send;
}
