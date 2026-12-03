//! Database row hydration for Soup's ID-based query modes. Cursor pages read
//! rows through the dynamic query's `database_row` arm.

#[cfg(test)]
mod test;

use chrono::{DateTime, Utc};
use model_entity::EntityType;
use model_owner::Owner;
use models_soup::{database_row::SoupDatabaseRow, item::SoupItem};
use sqlx::{Execute, FromRow};
use uuid::Uuid;

use crate::domain::models::AdvancedSortParams;
use crate::outbound::pg_soup_repo::support_access::{Reader, fetch_widened, kind};

#[derive(FromRow)]
struct DatabaseRowRow {
    id: Uuid,
    table_id: Uuid,
    database_id: Uuid,
    position: String,
    created_by: Option<String>,
    owner_id: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

pub(super) async fn by_ids(
    db: impl Into<Reader<'_>>,
    req: AdvancedSortParams<'_>,
) -> Result<Vec<SoupItem<()>>, sqlx::Error> {
    let reader = db.into();
    let db = reader.pool;
    let ids = req
        .entities
        .iter()
        .filter(|entity| entity.entity_type == EntityType::DatabaseRow)
        .filter_map(|entity| entity.entity_id.parse::<Uuid>().ok())
        .collect::<Vec<_>>();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut query = sqlx::query_file_as!(
        DatabaseRowRow,
        "src/outbound/pg_soup_repo/database_row/by_ids.sql",
        req.user_id.as_ref(),
        &ids,
    );
    let widened = reader
        .widened(req.user_id.as_ref(), query.sql(), &[kind::DATABASE])
        .await?;
    let rows = match widened {
        Some(widened) => fetch_widened(db, &widened, &mut query).await?,
        None => query.fetch_all(db).await?,
    };
    rows.into_iter()
        .map(|row| {
            Ok(SoupItem::DatabaseRow(SoupDatabaseRow {
                id: row.id,
                table_id: row.table_id,
                database_id: row.database_id,
                position: row.position,
                owner_id: Owner::from_principal_str(&row.owner_id).map_err(super::type_err)?,
                created_by: row.created_by,
                created_at: row.created_at,
                updated_at: row.updated_at,
                extra: (),
            }))
        })
        .collect()
}
