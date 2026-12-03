//! Worker grants, resolved through the caller's current sharing sources.

use super::SourceIds;
use crate::domain::models::AccessLevel;
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::str::FromStr;
use uuid::Uuid;

/// Highest grant on each worker the sources reach.
pub async fn list_worker_access(
    pool: &PgPool,
    sources: &SourceIds,
) -> Result<Vec<(Uuid, AccessLevel)>, sqlx::Error> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT a.id, ea.access_level::text
         FROM worker_entities a
         JOIN entity_access ea ON ea.entity_id = a.id AND ea.entity_type = 'worker'
         WHERE ea.source_id = ANY($1)",
    )
    .bind(&sources.0)
    .fetch_all(pool)
    .await?;
    let mut grants = BTreeMap::<Uuid, AccessLevel>::new();
    for (id, level) in rows {
        let level =
            AccessLevel::from_str(&level).map_err(|error| sqlx::Error::Decode(error.into()))?;
        grants
            .entry(id)
            .and_modify(|highest| *highest = (*highest).max(level))
            .or_insert(level);
    }
    Ok(grants.into_iter().collect())
}

/// Resolve one worker. A grant without its worker row grants nothing.
pub async fn get_worker_access(
    pool: &PgPool,
    id: Uuid,
    sources: &SourceIds,
) -> Result<Option<AccessLevel>, sqlx::Error> {
    let levels: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT ea.access_level::text
         FROM entity_access ea
         JOIN worker_entities a ON a.id = ea.entity_id
         WHERE ea.entity_id = $1 AND ea.entity_type = 'worker' AND ea.source_id = ANY($2)",
    )
    .bind(id)
    .bind(&sources.0)
    .fetch_all(pool)
    .await?;
    super::database_access::highest_access_level(&levels)
}
