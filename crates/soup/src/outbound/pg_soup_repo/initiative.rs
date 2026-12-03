//! Initiative hydration for Soup's ID-based query modes.

#[cfg(test)]
mod test;

use chrono::{DateTime, Utc};
use model_entity::EntityType;
use model_owner::Owner;
use models_soup::{initiative::SoupInitiative, item::SoupItem};
use sqlx::{Execute, FromRow};
use uuid::Uuid;

use crate::domain::models::AdvancedSortParams;
use crate::outbound::pg_soup_repo::support_access::{Reader, fetch_widened, kind};

#[derive(FromRow)]
struct InitiativeRow {
    id: Uuid,
    name: String,
    appearance: Option<serde_json::Value>,
    owner_user_id: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    viewed_at: Option<DateTime<Utc>>,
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
        .filter(|entity| entity.entity_type == EntityType::Initiative)
        .filter_map(|entity| entity.entity_id.parse::<Uuid>().ok())
        .collect::<Vec<_>>();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut query = sqlx::query_file_as!(
        InitiativeRow,
        "src/outbound/pg_soup_repo/initiative/by_ids.sql",
        req.user_id.as_ref(),
        &ids,
    );
    let widened = reader
        .widened(req.user_id.as_ref(), query.sql(), &[kind::INITIATIVE])
        .await?;
    let rows = match widened {
        Some(widened) => fetch_widened(db, &widened, &mut query).await?,
        None => query.fetch_all(db).await?,
    };
    rows.into_iter()
        .map(|row| {
            Ok(SoupItem::Initiative(SoupInitiative {
                appearance: row
                    .appearance
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(super::type_err)?,
                id: row.id,
                name: row.name,
                owner_id: Owner::from_principal_str(&row.owner_user_id).map_err(super::type_err)?,
                created_at: row.created_at,
                updated_at: row.updated_at,
                viewed_at: row.viewed_at,
                extra: (),
            }))
        })
        .collect()
}
