//! Dashboard grants, resolved through the caller's current sharing sources.

use super::SourceIds;
use crate::domain::models::AccessLevel;
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

/// Highest grant on each dashboard the sources reach.
pub async fn list_dashboard_access(
    pool: &PgPool,
    sources: &SourceIds,
) -> Result<Vec<(Uuid, AccessLevel)>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT d.id, ea.access_level AS "access_level!: AccessLevel"
           FROM dashboard_entities d
           JOIN entity_access ea ON ea.entity_id = d.id AND ea.entity_type = 'dashboard'
           WHERE ea.source_id = ANY($1)"#,
        &sources.0,
    )
    .fetch_all(pool)
    .await?;
    let mut grants = BTreeMap::<Uuid, AccessLevel>::new();
    for row in rows {
        grants
            .entry(row.id)
            .and_modify(|level| *level = (*level).max(row.access_level))
            .or_insert(row.access_level);
    }
    Ok(grants.into_iter().collect())
}

/// Resolve one dashboard. A grant without its dashboard row grants nothing.
pub async fn get_dashboard_access(
    pool: &PgPool,
    id: Uuid,
    sources: &SourceIds,
) -> Result<Option<AccessLevel>, sqlx::Error> {
    let levels = sqlx::query_scalar!(
        r#"SELECT ea.access_level::text
           FROM entity_access ea
           JOIN dashboard_entities d ON d.id = ea.entity_id
           WHERE ea.entity_id = $1 AND ea.entity_type = 'dashboard' AND ea.source_id = ANY($2)"#,
        id,
        &sources.0,
    )
    .fetch_all(pool)
    .await?;
    super::database_access::highest_access_level(&levels)
}
