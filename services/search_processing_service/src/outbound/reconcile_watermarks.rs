//! DynamoDB adapter for the reconcile task's watermarks.
//!
//! The watermarks share the backfill job table: one item per key, with no
//! `expires_at`, so the table's TTL never removes them. Job ids are UUIDs, so
//! a watermark key cannot collide with one.

use std::sync::Arc;

use aws_sdk_dynamodb::{Client, types::AttributeValue};
use chrono::{DateTime, Utc};

use crate::domain::reconcile::WatermarkStore;

const ID_ATTRIBUTE: &str = "id";
const WATERMARK_ATTRIBUTE: &str = "watermark";

pub struct DynamoWatermarkStore {
    client: Client,
    table: Arc<str>,
}

impl DynamoWatermarkStore {
    pub fn new(client: Client, table: impl Into<Arc<str>>) -> Self {
        Self {
            client,
            table: table.into(),
        }
    }
}

impl WatermarkStore for DynamoWatermarkStore {
    async fn load(&self, key: &str) -> anyhow::Result<Option<DateTime<Utc>>> {
        let response = self
            .client
            .get_item()
            .table_name(self.table.as_ref())
            .key(ID_ATTRIBUTE, AttributeValue::S(key.to_string()))
            .consistent_read(true)
            .send()
            .await?;
        let Some(raw) = response
            .item
            .as_ref()
            .and_then(|item| item.get(WATERMARK_ATTRIBUTE))
            .and_then(|value| value.as_s().ok())
        else {
            return Ok(None);
        };
        Ok(Some(DateTime::parse_from_rfc3339(raw)?.with_timezone(&Utc)))
    }

    async fn save(&self, key: &str, at: DateTime<Utc>) -> anyhow::Result<()> {
        self.client
            .put_item()
            .table_name(self.table.as_ref())
            .item(ID_ATTRIBUTE, AttributeValue::S(key.to_string()))
            .item(WATERMARK_ATTRIBUTE, AttributeValue::S(at.to_rfc3339()))
            .send()
            .await?;
        Ok(())
    }
}
