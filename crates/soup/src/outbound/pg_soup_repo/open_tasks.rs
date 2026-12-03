//! The open-tasks read behind chat's work context: tasks assigned to the
//! viewer that are not completed, newest change first.
//!
//! `ListEntities` answers the same question through the general soup query,
//! which builds the viewer's whole visible document set before filtering on
//! properties. This query starts from the viewer's assignments instead and
//! applies the same document gate (existence, deletion, `entity_access`) to
//! each one.

#[cfg(test)]
mod test;

use sqlx::Row;
use system_properties::{StatusOption, SystemPropertyKey};

use crate::domain::models::OpenTask;
use crate::outbound::pg_soup_repo::candidate_gates::document_gate;
use crate::outbound::pg_soup_repo::support_access::{Reader, kind};
use macro_user_id::user_id::MacroUserIdStr;

/// The gate's subquery aliases `"Document"` as `d`, so the candidate id must
/// come from the outer `entity_properties` row: `d.id` inside the gate would
/// compare the gate's own row with itself.
const CANDIDATE_ID_SQL: &str = "ep_assignees.entity_id";

pub(super) fn build_query() -> String {
    format!(
        include_str!("open_tasks/query.sql"),
        assignees = SystemPropertyKey::ASSIGNEES_UUID,
        status = SystemPropertyKey::STATUS_UUID,
        completed = StatusOption::COMPLETED_UUID,
        document_gate = document_gate(CANDIDATE_ID_SQL, None),
    )
}

/// Up to `limit` open tasks assigned to `user`, most recently updated first.
#[tracing::instrument(err, skip(db))]
pub(super) async fn open_tasks(
    db: impl Into<Reader<'_>>,
    user: MacroUserIdStr<'_>,
    limit: u16,
) -> Result<Vec<OpenTask>, sqlx::Error> {
    let reader = db.into();
    let db = reader.pool;
    let sql = build_query();
    let sql = match reader
        .widened(user.as_ref(), &sql, &[kind::DOCUMENT])
        .await?
    {
        Some(widened) => widened,
        None => sql,
    };
    sqlx::QueryBuilder::<sqlx::Postgres>::new(sql)
        .build()
        .bind(user.as_ref())
        .bind(i64::from(limit))
        .try_map(|row: sqlx::postgres::PgRow| {
            Ok(OpenTask {
                id: row.try_get("id")?,
                name: row.try_get("name")?,
                updated_at: row.try_get("updated_at")?,
            })
        })
        .fetch_all(db)
        .await
}
