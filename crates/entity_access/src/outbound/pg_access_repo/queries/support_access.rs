//! Support full access: who the rule applies to, what it covers, and the
//! audit record of each grant. The rule itself is SQL
//! (`support_full_access_*`, migration `20261116192526`), so these queries
//! and the list and search queries elsewhere all ask the same functions.

#[cfg(not(test))]
use cached::proc_macro::cached;

use crate::domain::models::{AccessLevel, SupportAccessAction};
use macro_user_id::{lowercased::Lowercase, user_id::MacroUserId};
use model_entity::EntityType;
use sqlx::PgPool;
use uuid::Uuid;

/// The team `user_id` has support full access to, if any. Almost every
/// caller is not a support seat, so the answer is kept briefly: it only
/// decides whether the per-entity question is worth asking, and that
/// question checks the rule again.
#[tracing::instrument(skip(pool, user_id), err)]
#[cfg_attr(
    not(test),
    cached(
        time = 10,
        result = true,
        key = "String",
        convert = r#"{ user_id.as_ref().to_string() }"#,
    )
)]
pub async fn support_full_access_team(
    pool: &PgPool,
    user_id: &MacroUserId<Lowercase<'_>>,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar!("SELECT support_full_access_team($1)", user_id.as_ref())
        .fetch_one(pool)
        .await
}

/// The requested entities the rule gives `user_id`.
#[tracing::instrument(skip(pool, entity_ids, user_id), err)]
pub async fn support_full_access_covered(
    pool: &PgPool,
    entity_type: EntityType,
    entity_ids: &[Uuid],
    user_id: &MacroUserId<Lowercase<'_>>,
) -> Result<Vec<Uuid>, sqlx::Error> {
    if support_full_access_team(pool, user_id).await?.is_none() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar!(
        r#"
        SELECT requested.id AS "id!"
        FROM unnest($3::uuid[]) AS requested(id)
        WHERE support_full_access_covers($1, $2, requested.id)
        "#,
        user_id.as_ref(),
        entity_type.as_ref(),
        entity_ids,
    )
    .fetch_all(pool)
    .await
}

/// Every live entity of one kind the rule gives `user_id`. A grant whose
/// entity row is gone, or trashed where the ordinary list hides trash, lists
/// nothing, as in the ordinary list queries.
#[tracing::instrument(skip(pool, user_id), err)]
pub async fn support_full_access_entities(
    pool: &PgPool,
    entity_type: EntityType,
    user_id: &MacroUserId<Lowercase<'_>>,
) -> Result<Vec<Uuid>, sqlx::Error> {
    if support_full_access_team(pool, user_id).await?.is_none() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar!(
        r#"
        SELECT covered.id AS "id!"
        FROM support_full_access_entities($1, $2) AS covered(id)
        WHERE CASE $2
            WHEN 'dashboard' THEN EXISTS (
                SELECT 1 FROM dashboard_entities e WHERE e.id = covered.id)
            WHEN 'app' THEN EXISTS (
                SELECT 1 FROM app_entities e WHERE e.id = covered.id)
            WHEN 'worker' THEN EXISTS (
                SELECT 1 FROM worker_entities e WHERE e.id = covered.id)
            WHEN 'crm_pipeline' THEN EXISTS (
                SELECT 1 FROM crm_pipeline_entities e WHERE e.id = covered.id)
            WHEN 'scheduled_action' THEN EXISTS (
                SELECT 1 FROM scheduled_action e WHERE e.id = covered.id)
            WHEN 'database' THEN EXISTS (
                SELECT 1 FROM database_entities e WHERE e.database_id = covered.id)
            WHEN 'form' THEN EXISTS (
                SELECT 1 FROM forms e WHERE e.id = covered.id AND e.trashed_at IS NULL)
            ELSE TRUE
        END
        ORDER BY covered.id
        "#,
        user_id.as_ref(),
        entity_type.as_ref(),
    )
    .fetch_all(pool)
    .await
}

/// The hour the audit record is kept per, so the in-process memo below never
/// outlives the row it stands for.
#[cfg(not(test))]
fn audit_hour() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since_epoch| since_epoch.as_secs() / 3600)
}

/// The level the rule gives, owner or edit: one stored setting, kept
/// briefly in this process since every widened check reads it.
#[tracing::instrument(skip(pool), err)]
#[cfg_attr(
    not(test),
    cached(time = 10, result = true, key = "()", convert = r#"{ () }"#)
)]
pub async fn support_full_access_level(pool: &PgPool) -> Result<AccessLevel, sqlx::Error> {
    sqlx::query_scalar!(r#"SELECT support_full_access_level() AS "level!: AccessLevel""#)
        .fetch_one(pool)
        .await
}

/// Write the audit row for something the rule gave or refused: one per
/// seat, entity, action and hour; `entity_id` is `None` for a list or search
/// of a whole kind. Errors with `RowNotFound` when `user_id` is not a support
/// seat with access right now, and writes nothing then. A written hour is
/// remembered in this process so a seat's repeated checks do not each write.
#[tracing::instrument(skip(pool, user_id, detail), err)]
#[cfg_attr(
    not(test),
    cached(
        time = 3600,
        result = true,
        key = "String",
        convert = r#"{ format!("{}:{}:{}:{}:{}:{}", user_id.as_ref(), entity_type.as_ref(), entity_id.map(|id| id.to_string()).unwrap_or_default(), action.as_str(), allowed, audit_hour()) }"#,
    )
)]
pub async fn record_support_access(
    pool: &PgPool,
    entity_type: EntityType,
    entity_id: Option<Uuid>,
    user_id: &MacroUserId<Lowercase<'_>>,
    action: SupportAccessAction,
    allowed: bool,
    detail: Option<&str>,
) -> Result<(), sqlx::Error> {
    let recorded = sqlx::query_scalar!(
        r#"SELECT support_full_access_record($1, $2, $3, $4, $5, $6) AS "recorded!""#,
        user_id.as_ref(),
        entity_type.as_ref(),
        entity_id,
        action.as_str(),
        allowed,
        detail,
    )
    .fetch_one(pool)
    .await?;
    if recorded {
        Ok(())
    } else {
        Err(sqlx::Error::RowNotFound)
    }
}
