//! Posts in the `scheduled_post` table. Content and deliveries are JSON
//! columns: a post is always read and written whole, under its revision.

#[cfg(test)]
mod test;

use std::str::FromStr;

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use macro_user_id::user_id::MacroUserIdStr;
use sqlx::PgPool;
use sqlx::types::Json;
use uuid::Uuid;

use crate::domain::models::{
    ApprovalState, Delivery, PostContent, PostFilter, PostId, PostStatus, ScheduledPost,
};
use crate::domain::ports::PostRepo;

/// Why a read or write failed.
#[derive(Debug, thiserror::Error)]
pub enum PgPostError {
    /// The database failed.
    #[error("scheduled post query failed")]
    Database(#[from] sqlx::Error),
    /// A stored row does not read back as a post.
    #[error("a stored scheduled post is malformed: {0}")]
    Malformed(String),
}

/// [`PostRepo`] over Postgres.
#[derive(Clone)]
pub struct PgPostRepo {
    pool: PgPool,
}

impl PgPostRepo {
    /// Over `pool`.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

struct PostRow {
    id: Uuid,
    user_id: String,
    content: Json<PostContent>,
    deliveries: Json<Vec<Delivery>>,
    scheduled_at: Option<DateTime<Utc>>,
    time_zone: String,
    status: String,
    approval: String,
    approval_id: Option<Uuid>,
    error: Option<String>,
    revision: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl TryFrom<PostRow> for ScheduledPost {
    type Error = PgPostError;

    fn try_from(row: PostRow) -> Result<Self, PgPostError> {
        let malformed = |what: &str| PgPostError::Malformed(format!("{what} of {}", row.id));
        Ok(Self {
            id: PostId(row.id),
            user_id: MacroUserIdStr::try_from(row.user_id.clone())
                .map_err(|_| malformed("user"))?,
            content: row.content.0,
            deliveries: row.deliveries.0,
            scheduled_at: row.scheduled_at,
            time_zone: Tz::from_str(&row.time_zone).map_err(|_| malformed("time zone"))?,
            status: PostStatus::from_str(&row.status).map_err(|_| malformed("status"))?,
            approval: ApprovalState::from_str(&row.approval).map_err(|_| malformed("approval"))?,
            approval_id: row.approval_id,
            error: row.error,
            revision: row.revision,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
    }
}

fn posts(rows: Vec<PostRow>) -> Result<Vec<ScheduledPost>, PgPostError> {
    rows.into_iter().map(ScheduledPost::try_from).collect()
}

impl PostRepo for PgPostRepo {
    type Err = PgPostError;

    #[tracing::instrument(name = "content.repo.insert", skip_all, fields(post_id = %post.id), err)]
    async fn insert(&self, post: &ScheduledPost) -> Result<(), PgPostError> {
        sqlx::query!(
            r#"
            INSERT INTO scheduled_post (
                id, user_id, content, deliveries, scheduled_at, time_zone, status,
                approval, approval_id, error, revision, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
            "#,
            post.id.0,
            post.user_id.to_string(),
            Json(&post.content) as _,
            Json(&post.deliveries) as _,
            post.scheduled_at,
            post.time_zone.name(),
            post.status.to_string(),
            post.approval.to_string(),
            post.approval_id,
            post.error,
            post.revision,
            post.created_at,
            post.updated_at,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    #[tracing::instrument(name = "content.repo.get", skip_all, fields(post_id = %id), err)]
    async fn get(
        &self,
        user: &MacroUserIdStr<'static>,
        id: PostId,
    ) -> Result<Option<ScheduledPost>, PgPostError> {
        let row = sqlx::query_as!(
            PostRow,
            r#"
            SELECT id, user_id, content AS "content: Json<PostContent>",
                deliveries AS "deliveries: Json<Vec<Delivery>>", scheduled_at, time_zone,
                status, approval, approval_id, error, revision, created_at, updated_at
            FROM scheduled_post
            WHERE id = $1 AND user_id = $2
            "#,
            id.0,
            user.to_string(),
        )
        .fetch_optional(&self.pool)
        .await?;
        row.map(ScheduledPost::try_from).transpose()
    }

    #[tracing::instrument(name = "content.repo.list", skip_all, fields(rows), err)]
    async fn list(
        &self,
        user: &MacroUserIdStr<'static>,
        filter: &PostFilter,
        limit: u32,
    ) -> Result<Vec<ScheduledPost>, PgPostError> {
        let rows = sqlx::query_as!(
            PostRow,
            r#"
            SELECT id, user_id, content AS "content: Json<PostContent>",
                deliveries AS "deliveries: Json<Vec<Delivery>>", scheduled_at, time_zone,
                status, approval, approval_id, error, revision, created_at, updated_at
            FROM scheduled_post
            WHERE user_id = $1
              AND ($2::timestamptz IS NULL OR scheduled_at IS NULL OR scheduled_at >= $2)
              AND ($3::timestamptz IS NULL OR scheduled_at IS NULL OR scheduled_at < $3)
              AND ($4::text IS NULL OR status = $4)
            ORDER BY scheduled_at NULLS LAST, id
            LIMIT $5
            "#,
            user.to_string(),
            filter.from,
            filter.to,
            filter.status.map(|status| status.to_string()),
            i64::from(limit),
        )
        .fetch_all(&self.pool)
        .await?;
        tracing::Span::current().record("rows", rows.len());
        posts(rows)
    }

    #[tracing::instrument(name = "content.repo.update", skip_all, fields(post_id = %post.id, read_revision), err)]
    async fn update(&self, post: &ScheduledPost, read_revision: i32) -> Result<bool, PgPostError> {
        let updated = sqlx::query!(
            r#"
            UPDATE scheduled_post
            SET content = $3, deliveries = $4, scheduled_at = $5, time_zone = $6,
                status = $7, approval = $8, approval_id = $9, error = $10,
                revision = $11, updated_at = $12
            WHERE id = $1 AND revision = $2
            "#,
            post.id.0,
            read_revision,
            Json(&post.content) as _,
            Json(&post.deliveries) as _,
            post.scheduled_at,
            post.time_zone.name(),
            post.status.to_string(),
            post.approval.to_string(),
            post.approval_id,
            post.error,
            post.revision,
            post.updated_at,
        )
        .execute(&self.pool)
        .await?;
        Ok(updated.rows_affected() == 1)
    }

    #[tracing::instrument(name = "content.repo.unasked", skip_all, err)]
    async fn unasked(&self, limit: u32) -> Result<Vec<ScheduledPost>, PgPostError> {
        let rows = sqlx::query_as!(
            PostRow,
            r#"
            SELECT id, user_id, content AS "content: Json<PostContent>",
                deliveries AS "deliveries: Json<Vec<Delivery>>", scheduled_at, time_zone,
                status, approval, approval_id, error, revision, created_at, updated_at
            FROM scheduled_post
            WHERE status = 'scheduled' AND approval = 'not_asked'
            ORDER BY updated_at
            LIMIT $1
            "#,
            i64::from(limit),
        )
        .fetch_all(&self.pool)
        .await?;
        posts(rows)
    }

    #[tracing::instrument(name = "content.repo.due", skip_all, err)]
    async fn due(&self, now: DateTime<Utc>, limit: u32) -> Result<Vec<ScheduledPost>, PgPostError> {
        let rows = sqlx::query_as!(
            PostRow,
            r#"
            SELECT id, user_id, content AS "content: Json<PostContent>",
                deliveries AS "deliveries: Json<Vec<Delivery>>", scheduled_at, time_zone,
                status, approval, approval_id, error, revision, created_at, updated_at
            FROM scheduled_post
            WHERE status = 'scheduled' AND scheduled_at <= $1
            ORDER BY scheduled_at
            LIMIT $2
            "#,
            now,
            i64::from(limit),
        )
        .fetch_all(&self.pool)
        .await?;
        posts(rows)
    }

    #[tracing::instrument(name = "content.repo.stalled", skip_all, err)]
    async fn stalled(
        &self,
        before: DateTime<Utc>,
        limit: u32,
    ) -> Result<Vec<ScheduledPost>, PgPostError> {
        let rows = sqlx::query_as!(
            PostRow,
            r#"
            SELECT id, user_id, content AS "content: Json<PostContent>",
                deliveries AS "deliveries: Json<Vec<Delivery>>", scheduled_at, time_zone,
                status, approval, approval_id, error, revision, created_at, updated_at
            FROM scheduled_post
            WHERE status = 'posting' AND updated_at < $1
            ORDER BY updated_at
            LIMIT $2
            "#,
            before,
            i64::from(limit),
        )
        .fetch_all(&self.pool)
        .await?;
        posts(rows)
    }
}
