//! The accessible-folder list of a support seat with support full access.
//!
//! The rule is SQL (`support_full_access_entities`, migration
//! `20261116192526`); this module only asks it. Anyone who is not such a
//! seat lists through the ordinary query, untouched.

#[cfg(test)]
mod test;

use macro_user_id::user_id::MacroUserIdStr;
use model::project::Project;
use sqlx::PgPool;

use super::map_project;

/// The folders a support seat with support full access lists: those it
/// holds a grant on and those its team owns. `None` for every other viewer.
/// The listing is recorded first; one that cannot be recorded is an error.
#[tracing::instrument(err, skip(pool))]
pub(super) async fn accessible_projects(
    pool: &PgPool,
    user_id: &str,
) -> Result<Option<Vec<Project>>, sqlx::Error> {
    let Ok(viewer) = MacroUserIdStr::parse_from_str(user_id) else {
        return Ok(None);
    };
    // Kept for ten seconds per viewer, so an ordinary viewer costs at most
    // one indexed lookup in that time.
    if entity_access::outbound::support_full_access_team(pool, &viewer)
        .await?
        .is_none()
    {
        return Ok(None);
    }
    let recorded = sqlx::query_scalar!(
        r#"SELECT support_full_access_record($1, 'project', NULL, 'list') AS "recorded!""#,
        user_id,
    )
    .fetch_one(pool)
    .await?;
    if !recorded {
        return Ok(None);
    }
    sqlx::query!(
        r#"
        WITH user_source_ids AS (
            SELECT cp.channel_id::text AS source_id
            FROM comms_channel_participants cp
            WHERE cp.user_id = $1 AND cp.left_at IS NULL
            UNION ALL
            SELECT t.team_id::text
            FROM team_user t
            WHERE t.user_id = $1
            UNION ALL
            SELECT $1
        )
        SELECT
            p.id,
            p.name,
            p."userId" AS "user_id",
            p."parentId" AS "parent_id",
            p."createdAt"::timestamptz AS "created_at",
            p."updatedAt"::timestamptz AS "updated_at",
            p."deletedAt"::timestamptz AS "deleted_at"
        FROM "Project" p
        WHERE p."deletedAt" IS NULL
            AND p.id IN (
                SELECT ea.entity_id::text
                FROM entity_access ea
                JOIN user_source_ids us ON us.source_id = ea.source_id
                WHERE ea.entity_type = 'project'
                UNION ALL
                SELECT covered.id::text
                FROM support_full_access_entities($1, 'project') AS covered(id)
            )
        ORDER BY p."updatedAt" DESC
        "#,
        user_id,
    )
    .try_map(|row| {
        map_project(
            row.id,
            row.name,
            row.user_id,
            row.parent_id,
            row.created_at,
            row.updated_at,
            row.deleted_at,
        )
    })
    .fetch_all(pool)
    .await
    .map(Some)
}
