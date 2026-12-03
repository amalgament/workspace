//! Grant lookup for live code projects on the caller's current team.

use super::SourceIds;
use crate::domain::models::AccessLevel;
use sqlx::PgPool;
use uuid::Uuid;

/// Highest grant on a live project whose team is among the caller's sources.
pub async fn get_code_project_access(
    pool: &PgPool,
    id: Uuid,
    sources: &SourceIds,
) -> Result<Option<AccessLevel>, sqlx::Error> {
    let levels: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT ea.access_level::text FROM code_projects p
         JOIN entity_access ea ON ea.entity_id = p.id AND ea.entity_type = 'code_project'
         WHERE p.id = $1 AND p.deleted_at IS NULL
           AND p.team_id::text = ANY($2) AND ea.source_id = ANY($2)",
    )
    .bind(id)
    .bind(&sources.0)
    .fetch_all(pool)
    .await?;
    super::database_access::highest_access_level(&levels)
}
