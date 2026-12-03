//! Support full access in Soup lists.
//!
//! Every Soup query decides what a viewer sees by matching `entity_access`
//! grants against the viewer's own sources. A support seat the platform
//! confirms as listed staff also gets what its team owns. That rule lives in
//! SQL (`support_full_access_entities`, migration `20261116192526`), and
//! Soup never restates it: for a seat, and only for a seat, a query is
//! prefixed with a CTE named `entity_access` that shadows the table for that
//! one statement and adds one grant to the viewer for each entity the rule
//! gives. Every access check in the query then reads the rule's entities like
//! any other grant, and nothing but the kinds a query names is added.
//!
//! An ordinary viewer's reader never widens, so their SQL text, parameters
//! and plans are the ones the queries render without this module.

#[cfg(test)]
mod test;

use chrono::{DateTime, Utc};
use document_sub_type::DocumentSubType;
use sqlx::{Execute, FromRow, PgPool, Postgres, postgres::PgRow};
use uuid::Uuid;

/// Rule kinds a Soup query can list. Mail threads, calendar events, channels,
/// calls, chats and agent sessions are not rule kinds and are never widened.
pub(super) mod kind {
    pub(in crate::outbound::pg_soup_repo) const DOCUMENT: &str = "document";
    pub(in crate::outbound::pg_soup_repo) const PROJECT: &str = "project";
    pub(in crate::outbound::pg_soup_repo) const INITIATIVE: &str = "initiative";
    /// Database rows are reached through their database.
    pub(in crate::outbound::pg_soup_repo) const DATABASE: &str = "database";
}

/// Where a Soup query reads from, and whether its viewer is a support seat
/// with support full access. Built from a bare pool it is an ordinary
/// viewer's reader.
#[derive(Clone, Copy)]
pub(super) struct Reader<'a> {
    pub(super) pool: &'a PgPool,
    /// The pool the seat's listings are recorded on. `Some` only for a seat.
    support_audit: Option<&'a PgPool>,
}

impl<'a> From<&'a PgPool> for Reader<'a> {
    fn from(pool: &'a PgPool) -> Self {
        Self {
            pool,
            support_audit: None,
        }
    }
}

impl<'a> Reader<'a> {
    /// The reader of a viewer that has support full access; `audit` is a
    /// writable pool for the record of what it lists.
    pub(super) fn support_seat(pool: &'a PgPool, audit: &'a PgPool) -> Self {
        Self {
            pool,
            support_audit: Some(audit),
        }
    }

    /// `sql` with the rule's entities of `kinds` added to what `viewer`
    /// holds grants on, or `None` when the query must run as written: the
    /// viewer is not a seat, `kinds` is empty, or the seat lost its access
    /// since the request began. The listing is recorded first; a listing
    /// that cannot be recorded is an error.
    ///
    /// `sql` must bind the viewer as `$1` and open with `WITH`.
    pub(super) async fn widened(
        self,
        viewer: &str,
        sql: &str,
        kinds: &[&str],
    ) -> Result<Option<String>, sqlx::Error> {
        let Some(audit) = self.support_audit else {
            return Ok(None);
        };
        if kinds.is_empty() {
            return Ok(None);
        }
        let listed: Vec<String> = kinds.iter().map(|kind| (*kind).to_owned()).collect();
        let recorded = sqlx::query_scalar!(
            r#"
            SELECT COALESCE(BOOL_AND(support_full_access_record($1, listed.kind, NULL, 'list')), FALSE) AS "recorded!"
            FROM unnest($2::text[]) AS listed(kind)
            "#,
            viewer,
            &listed,
        )
        .fetch_one(audit)
        .await?;
        if !recorded {
            return Ok(None);
        }
        with_rule_grants(sql, &listed).map(Some)
    }
}

/// Prefixes `sql` with the CTE that shadows `entity_access`. The rule's
/// entities are collected once per statement; the shadow is inlined at each
/// use, so the table's indexes still serve its own rows.
fn with_rule_grants(sql: &str, kinds: &[String]) -> Result<String, sqlx::Error> {
    // A query file may open with comment lines.
    let statement_start = sql
        .lines()
        .take_while(|line| line.trim().is_empty() || line.trim_start().starts_with("--"))
        .map(|line| line.len() + 1)
        .sum::<usize>();
    let Some(rest) = sql
        .get(statement_start..)
        .and_then(|statement| statement.trim_start().strip_prefix("WITH"))
    else {
        return Err(sqlx::Error::Protocol(
            "a support seat query must open with WITH".to_owned(),
        ));
    };
    let kinds = kinds
        .iter()
        .map(|kind| format!("'{kind}'"))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(format!(
        r#"WITH support_full_access_grants AS MATERIALIZED (
        SELECT covered.id AS entity_id, listed.kind AS entity_type
        FROM unnest(ARRAY[{kinds}]) AS listed(kind),
            LATERAL support_full_access_entities($1, listed.kind) AS covered(id)
    ),
    entity_access AS NOT MATERIALIZED (
        SELECT id, entity_id, entity_type, source_id, source_type, access_level,
            granted_from_project_id, created_at, updated_at
        FROM entity_access
        UNION ALL
        SELECT NULL::bigint, entity_id, entity_type, $1, 'user'::entity_access_source_type,
            support_full_access_level(), NULL::text, NOW(), NOW()
        FROM support_full_access_grants
    ),{rest}"#
    ))
}

/// Runs a statically checked query under its widened text, with the
/// arguments already bound to it. The text is the checked statement behind
/// the shadowing CTE, so it cannot be a static query of its own.
pub(super) async fn fetch_widened<'q, Row>(
    pool: &PgPool,
    widened: &str,
    checked: &mut impl Execute<'q, Postgres>,
) -> Result<Vec<Row>, sqlx::Error>
where
    Row: for<'r> FromRow<'r, PgRow> + Send + Unpin,
{
    let arguments = checked
        .take_arguments()
        .map_err(sqlx::Error::Encode)?
        .unwrap_or_default();
    sqlx::query_as_with(widened, arguments)
        .fetch_all(pool)
        .await
}

/// A row of the statically checked document, chat and folder queries, read
/// by column name when a support seat runs one widened. The names are the
/// queries' own aliases, checker annotations included.
#[derive(FromRow)]
pub(super) struct ListedRow {
    #[sqlx(rename = "item_type!")]
    pub(super) item_type: String,
    #[sqlx(rename = "id!")]
    pub(super) id: String,
    /// Upstream's entity appearance; null for kinds that have none.
    pub(super) appearance: Option<serde_json::Value>,
    pub(super) document_version_id: Option<String>,
    #[sqlx(rename = "user_id!")]
    pub(super) user_id: String,
    #[sqlx(rename = "name!")]
    pub(super) name: String,
    pub(super) branched_from_id: Option<String>,
    pub(super) branched_from_version_id: Option<i64>,
    pub(super) document_family_id: Option<i64>,
    pub(super) file_type: Option<String>,
    #[sqlx(rename = "created_at!")]
    pub(super) created_at: DateTime<Utc>,
    #[sqlx(rename = "updated_at!")]
    pub(super) updated_at: DateTime<Utc>,
    pub(super) project_id: Option<String>,
    pub(super) is_persistent: Option<bool>,
    pub(super) model: Option<String>,
    pub(super) sha: Option<String>,
    #[sqlx(rename = "sub_type?: DocumentSubType")]
    pub(super) sub_type: Option<DocumentSubType>,
    #[sqlx(rename = "is_email_attachment!", default)]
    pub(super) is_email_attachment: bool,
    #[sqlx(rename = "is_important!", default)]
    pub(super) is_important: bool,
    #[sqlx(rename = "status_option_ids!: Vec<Uuid>", default)]
    pub(super) status_option_ids: Vec<Uuid>,
    pub(super) viewed_at: Option<DateTime<Utc>>,
    pub(super) is_completed: Option<bool>,
    pub(super) deleted_at: Option<DateTime<Utc>>,
}
