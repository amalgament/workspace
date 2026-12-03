//! Team-scoped Postgres metadata and audit repository.

use crate::domain::models::{
    CodeCommit, CodeDraft, CodeProject, CodeProjectError as Error, ProjectKind,
};
use crate::domain::ports::{ArtifactsRepoPort, CodeProjectRepo};

#[cfg(test)]
mod test;
use async_trait::async_trait;
use entity_access::domain::models::AccessLevel;
use entity_access_db_utils::EntityAccessSourceType;
use model_entity::EntityType;
use sqlx::PgPool;
use uuid::Uuid;

/// How often a build waits for another build of the same project.
const LOCK_ATTEMPTS: u32 = 150;
/// How long it waits between tries.
const LOCK_RETRY: std::time::Duration = std::time::Duration::from_millis(200);

/// SQLx-backed code project metadata.
pub struct PgCodeRepo {
    pool: PgPool,
}
impl PgCodeRepo {
    /// Construct from a MacroDB pool.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Remove expired project data. A row lock prevents concurrent harnesses
    /// from deleting the same remote repository; a failed call is retried later.
    pub async fn purge_due(&self, artifacts: &dyn ArtifactsRepoPort) -> Result<u64, Error> {
        self.purge_due_batch(artifacts, 20).await
    }

    async fn purge_due_batch(
        &self,
        artifacts: &dyn ArtifactsRepoPort,
        limit: i64,
    ) -> Result<u64, Error> {
        let ids = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM code_projects \
             WHERE deleted_at IS NOT NULL AND purge_after <= now() \
             ORDER BY COALESCE(purge_attempted_at, purge_after), id LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let mut purged = 0;
        for id in ids {
            let mut tx = self.pool.begin().await.map_err(db)?;
            let row = sqlx::query_as::<_, (String, String)>(
                "SELECT artifacts_namespace, artifacts_repo FROM code_projects \
                 WHERE id = $1 AND deleted_at IS NOT NULL AND purge_after <= now() \
                 FOR UPDATE SKIP LOCKED",
            )
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
            let Some((namespace, repo)) = row else {
                continue;
            };
            if let Err(error) = artifacts.delete_repo(&namespace, &repo).await {
                tracing::warn!(project_id = %id, %error, "code project purge retry scheduled");
                sqlx::query("UPDATE code_projects SET purge_attempted_at = now() WHERE id = $1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
                tx.commit().await.map_err(db)?;
                continue;
            }
            sqlx::query("DELETE FROM code_projects WHERE id = $1 AND deleted_at IS NOT NULL")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            tx.commit().await.map_err(db)?;
            purged += 1;
        }
        Ok(purged)
    }
}

struct ProjectRow {
    id: Uuid,
    team_id: Uuid,
    kind: String,
    name: String,
    artifacts_namespace: String,
    artifacts_repo: String,
    default_branch: String,
    head_sha: Option<String>,
    size_bytes: i64,
    created_by: String,
    deleted_at: Option<chrono::DateTime<chrono::Utc>>,
}
impl TryFrom<ProjectRow> for CodeProject {
    type Error = Error;
    fn try_from(row: ProjectRow) -> Result<Self, Error> {
        Ok(Self {
            id: row.id,
            team_id: row.team_id,
            kind: ProjectKind::parse(&row.kind)
                .ok_or(Error::Storage("unknown project kind".into()))?,
            name: row.name,
            namespace: row.artifacts_namespace,
            repo: row.artifacts_repo,
            default_branch: row.default_branch,
            head_sha: row.head_sha,
            size_bytes: row.size_bytes,
            created_by: row.created_by,
            deleted_at: row.deleted_at,
        })
    }
}
#[derive(sqlx::FromRow)]
struct CommitRow {
    project_id: Uuid,
    sha: String,
    parent_sha: Option<String>,
    branch: String,
    message: String,
    author_user_id: Option<String>,
    via: String,
    created_at: chrono::DateTime<chrono::Utc>,
    merged_into: Option<String>,
}
impl From<CommitRow> for CodeCommit {
    fn from(r: CommitRow) -> Self {
        Self {
            project_id: r.project_id,
            sha: r.sha,
            parent_sha: r.parent_sha,
            branch: r.branch,
            message: r.message,
            author_user_id: r.author_user_id,
            via: r.via,
            created_at: r.created_at,
            merged_into: r.merged_into,
        }
    }
}
fn db(error: sqlx::Error) -> Error {
    Error::Storage(error.to_string())
}

/// The head of an open draft branch, with the project row locked: its newest
/// commit, or the commit it was opened from. `None` when the project is gone
/// or the draft is not open, so a merged or dropped draft takes no writes.
async fn draft_head(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    team: Uuid,
    id: Uuid,
    branch: &str,
) -> Result<Option<String>, Error> {
    let locked = sqlx::query!("SELECT id FROM code_projects WHERE team_id = $1 AND id = $2 AND deleted_at IS NULL FOR UPDATE", team, id).fetch_optional(&mut **tx).await.map_err(db)?.is_some();
    if !locked {
        return Ok(None);
    }
    let Some(base) = sqlx::query_scalar!(
        "SELECT base_sha FROM code_drafts WHERE project_id = $1 AND branch = $2 AND state = 'open'",
        id,
        branch
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?
    else {
        return Ok(None);
    };
    let newest = sqlx::query_scalar!("SELECT sha FROM code_commits WHERE project_id = $1 AND branch = $2 ORDER BY created_at DESC LIMIT 1", id, branch).fetch_optional(&mut **tx).await.map_err(db)?;
    Ok(Some(newest.unwrap_or(base)))
}

#[async_trait]
impl CodeProjectRepo for PgCodeRepo {
    async fn can_delete(&self, team: Uuid, user: &str) -> Result<bool, Error> {
        sqlx::query_scalar!("SELECT EXISTS (SELECT 1 FROM team_user WHERE team_id = $1 AND user_id = $2 AND team_role::text IN ('owner', 'admin')) AS \"allowed!\"", team, user).fetch_one(&self.pool).await.map_err(db)
    }
    async fn count(&self, team: Uuid) -> Result<i64, Error> {
        sqlx::query_scalar!(
            "SELECT count(*) FROM code_projects WHERE team_id = $1 AND deleted_at IS NULL",
            team
        )
        .fetch_one(&self.pool)
        .await
        .map_err(db)
        .map(|v| v.unwrap_or(0))
    }
    async fn create(&self, p: &CodeProject, initial: &CodeCommit) -> Result<(), Error> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        sqlx::query!(
            "SELECT pg_advisory_xact_lock(hashtextextended($1, 9201))",
            p.team_id.to_string()
        )
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        let active = sqlx::query_scalar!(
            "SELECT count(*) FROM code_projects WHERE team_id = $1 AND deleted_at IS NULL",
            p.team_id
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?
        .unwrap_or(0);
        if active >= crate::domain::models::MAX_TEAM_PROJECTS {
            return Err(Error::Limit("projects per team"));
        }
        sqlx::query!("INSERT INTO code_projects (id, team_id, kind, name, artifacts_namespace, artifacts_repo, default_branch, head_sha, size_bytes, created_by) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)", p.id, p.team_id, p.kind.as_str(), p.name, p.namespace, p.repo, p.default_branch, p.head_sha, p.size_bytes, p.created_by).execute(&mut *tx).await.map_err(db)?;
        entity_access_db_utils::insert_entity_access_row(
            &mut tx,
            &p.id,
            EntityType::CodeProject,
            &p.created_by,
            EntityAccessSourceType::User,
            AccessLevel::Owner,
        )
        .await
        .map_err(db)?;
        entity_access_db_utils::team_share::upsert_direct(
            &mut tx,
            &p.id,
            EntityType::CodeProject,
            p.team_id,
            AccessLevel::View,
        )
        .await
        .map_err(db)?;
        sqlx::query!("INSERT INTO code_commits (project_id, sha, parent_sha, branch, message, author_user_id, via, created_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)", initial.project_id, initial.sha, initial.parent_sha, initial.branch, initial.message, initial.author_user_id, initial.via, initial.created_at).execute(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(())
    }
    async fn list(&self, team: Uuid) -> Result<Vec<CodeProject>, Error> {
        let rows = sqlx::query_as!(ProjectRow, "SELECT id, team_id, kind, name, artifacts_namespace, artifacts_repo, default_branch, head_sha, size_bytes, created_by, deleted_at FROM code_projects WHERE team_id = $1 AND deleted_at IS NULL ORDER BY created_at DESC LIMIT 200", team).fetch_all(&self.pool).await.map_err(db)?;
        rows.into_iter().map(CodeProject::try_from).collect()
    }
    async fn get(&self, team: Uuid, id: Uuid) -> Result<Option<CodeProject>, Error> {
        sqlx::query_as!(ProjectRow, "SELECT id, team_id, kind, name, artifacts_namespace, artifacts_repo, default_branch, head_sha, size_bytes, created_by, deleted_at FROM code_projects WHERE team_id = $1 AND id = $2 AND deleted_at IS NULL", team, id).fetch_optional(&self.pool).await.map_err(db)?.map(CodeProject::try_from).transpose()
    }
    async fn branch_head(
        &self,
        team: Uuid,
        id: Uuid,
        branch: &str,
    ) -> Result<Option<String>, Error> {
        if branch == "main" {
            sqlx::query_scalar!("SELECT head_sha FROM code_projects WHERE team_id = $1 AND id = $2 AND deleted_at IS NULL", team, id).fetch_optional(&self.pool).await.map_err(db).map(Option::flatten)
        } else {
            let commit = sqlx::query_scalar!("SELECT c.sha FROM code_commits c JOIN code_projects p ON p.id = c.project_id WHERE p.team_id = $1 AND p.id = $2 AND p.deleted_at IS NULL AND c.branch = $3 ORDER BY c.created_at DESC LIMIT 1", team, id, branch).fetch_optional(&self.pool).await.map_err(db)?;
            if commit.is_some() {
                Ok(commit)
            } else {
                sqlx::query_scalar!("SELECT d.base_sha FROM code_drafts d JOIN code_projects p ON p.id = d.project_id WHERE p.team_id = $1 AND p.id = $2 AND p.deleted_at IS NULL AND d.branch = $3 AND d.state = 'open'", team, id, branch).fetch_optional(&self.pool).await.map_err(db)
            }
        }
    }
    async fn record_commit(
        &self,
        team: Uuid,
        c: &CodeCommit,
        expected: Option<&str>,
        tree_bytes: i64,
    ) -> Result<bool, Error> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        // The head may already be this commit when a concurrent write's
        // recovery adopted it between the push and this record.
        let updated = if c.branch == "main" {
            sqlx::query!("UPDATE code_projects SET head_sha = $4, size_bytes = $5, updated_at = now() WHERE team_id = $1 AND id = $2 AND deleted_at IS NULL AND (head_sha IS NOT DISTINCT FROM $3 OR head_sha = $4)", team, c.project_id, expected, c.sha, tree_bytes).execute(&mut *tx).await.map_err(db)?.rows_affected()
        } else {
            match draft_head(&mut tx, team, c.project_id, &c.branch).await? {
                Some(head) if Some(head.as_str()) == expected || head == c.sha => sqlx::query!(
                    "UPDATE code_projects SET updated_at = now() WHERE team_id = $1 AND id = $2",
                    team,
                    c.project_id
                )
                .execute(&mut *tx)
                .await
                .map_err(db)?
                .rows_affected(),
                _ => 0,
            }
        };
        if updated == 0 {
            return Ok(false);
        }
        // A row a recovery wrote for this same commit gets its real author.
        sqlx::query!("INSERT INTO code_commits (project_id, sha, parent_sha, branch, message, author_user_id, via, created_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT (project_id, sha) DO UPDATE SET message = EXCLUDED.message, author_user_id = EXCLUDED.author_user_id, via = EXCLUDED.via WHERE code_commits.via = 'recovered'", c.project_id, c.sha, c.parent_sha, c.branch, c.message, c.author_user_id, c.via, c.created_at).execute(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(true)
    }
    async fn adopt_remote(
        &self,
        team: Uuid,
        id: Uuid,
        branch: &str,
        expected: &str,
        new_head: &str,
        commits: &[CodeCommit],
        tree_bytes: i64,
    ) -> Result<bool, Error> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let adopted = if branch == "main" {
            let moved = sqlx::query!("UPDATE code_projects SET head_sha = $4, size_bytes = $5, updated_at = now() WHERE team_id = $1 AND id = $2 AND deleted_at IS NULL AND head_sha = $3", team, id, expected, new_head, tree_bytes).execute(&mut *tx).await.map_err(db)?.rows_affected() == 1;
            if moved {
                // A draft whose head is now main was merged before its record was lost.
                sqlx::query!("UPDATE code_drafts d SET state = 'merged' WHERE d.project_id = $1 AND d.state = 'open' AND d.branch IN (SELECT c.branch FROM code_commits c WHERE c.project_id = $1 AND c.sha = $2 AND c.branch <> 'main')", id, new_head).execute(&mut *tx).await.map_err(db)?;
            }
            moved
        } else {
            draft_head(&mut tx, team, id, branch).await?.as_deref() == Some(expected)
        };
        if !adopted {
            return Ok(false);
        }
        for c in commits {
            sqlx::query!("INSERT INTO code_commits (project_id, sha, parent_sha, branch, message, author_user_id, via, created_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT (project_id, sha) DO NOTHING", id, c.sha, c.parent_sha, branch, c.message, c.author_user_id, c.via, c.created_at).execute(&mut *tx).await.map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        Ok(true)
    }
    async fn history(
        &self,
        team: Uuid,
        id: Uuid,
        reference: Option<&str>,
        limit: i64,
    ) -> Result<Vec<CodeCommit>, Error> {
        sqlx::query_as::<_, CommitRow>(
            "WITH RECURSIVE versions AS ( \
               SELECT c.project_id, c.sha, c.parent_sha, c.branch, c.message, c.author_user_id, c.via, c.created_at, 1::bigint AS depth \
               FROM code_projects p JOIN code_commits c ON c.project_id = p.id \
               WHERE p.team_id = $1 AND p.id = $2 AND p.deleted_at IS NULL \
                 AND c.sha = CASE WHEN $3 IS NULL OR $3 = p.default_branch THEN p.head_sha \
                   ELSE COALESCE( \
                     (SELECT b.sha FROM code_commits b WHERE b.project_id = p.id AND b.branch = $3 ORDER BY b.created_at DESC LIMIT 1), \
                     (SELECT s.sha FROM code_commits s WHERE s.project_id = p.id AND s.sha = $3)) END \
               UNION ALL \
               SELECT c.project_id, c.sha, c.parent_sha, c.branch, c.message, c.author_user_id, c.via, c.created_at, v.depth + 1 \
               FROM versions v JOIN code_commits c ON c.project_id = v.project_id AND c.sha = v.parent_sha \
               WHERE v.depth < $4 \
             ) \
             SELECT v.project_id, v.sha, v.parent_sha, v.branch, v.message, v.author_user_id, v.via, v.created_at, \
               CASE WHEN d.state = 'merged' THEN 'main'::text END AS merged_into \
             FROM versions v LEFT JOIN code_drafts d ON d.project_id = v.project_id AND d.branch = v.branch \
             ORDER BY v.depth LIMIT $4",
        )
        .bind(team)
        .bind(id)
        .bind(reference)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(db)
        .map(|rows| rows.into_iter().map(Into::into).collect())
    }
    async fn create_draft(&self, team: Uuid, d: &CodeDraft) -> Result<(), Error> {
        sqlx::query!("INSERT INTO code_drafts (project_id, branch, base_sha, created_by, state) SELECT id, $3, $4, $5, 'open' FROM code_projects WHERE team_id = $1 AND id = $2 AND deleted_at IS NULL", team, d.project_id, d.branch, d.base_sha, d.created_by).execute(&self.pool).await.map_err(db)?;
        Ok(())
    }
    async fn list_drafts(&self, team: Uuid, id: Uuid) -> Result<Vec<CodeDraft>, Error> {
        let rows: Vec<(Uuid, String, String, String, String)> = sqlx::query_as(
            "SELECT d.project_id, d.branch, d.base_sha, d.created_by, d.state \
             FROM code_drafts d JOIN code_projects p ON p.id = d.project_id \
             WHERE p.team_id = $1 AND p.id = $2 AND p.deleted_at IS NULL \
             AND d.state = 'open' ORDER BY d.branch",
        )
        .bind(team)
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        Ok(rows
            .into_iter()
            .map(
                |(project_id, branch, base_sha, created_by, state)| CodeDraft {
                    project_id,
                    branch,
                    base_sha,
                    created_by,
                    state,
                },
            )
            .collect())
    }
    async fn get_draft(
        &self,
        team: Uuid,
        id: Uuid,
        branch: &str,
    ) -> Result<Option<CodeDraft>, Error> {
        let row = sqlx::query_as!(CodeDraft, "SELECT d.project_id, d.branch, d.base_sha, d.created_by, d.state FROM code_drafts d JOIN code_projects p ON p.id = d.project_id WHERE p.team_id = $1 AND p.id = $2 AND p.deleted_at IS NULL AND d.branch = $3", team, id, branch).fetch_optional(&self.pool).await.map_err(db)?;
        Ok(row)
    }
    async fn set_draft_state(
        &self,
        team: Uuid,
        id: Uuid,
        branch: &str,
        state: &str,
    ) -> Result<(), Error> {
        sqlx::query!("UPDATE code_drafts d SET state = $4 FROM code_projects p WHERE d.project_id = p.id AND p.team_id = $1 AND p.id = $2 AND p.deleted_at IS NULL AND d.branch = $3", team, id, branch, state).execute(&self.pool).await.map_err(db)?;
        Ok(())
    }
    async fn fast_forward_draft(
        &self,
        team: Uuid,
        id: Uuid,
        branch: &str,
        expected_main: &str,
        new_head: &str,
        tree_bytes: i64,
    ) -> Result<bool, Error> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let moved = sqlx::query!("UPDATE code_projects p SET head_sha = $5, size_bytes = $6, updated_at = now() FROM code_drafts d WHERE p.team_id = $1 AND p.id = $2 AND p.deleted_at IS NULL AND p.head_sha = $4 AND d.project_id = p.id AND d.branch = $3 AND d.state = 'open' AND d.base_sha = $4", team, id, branch, expected_main, new_head, tree_bytes).execute(&mut *tx).await.map_err(db)?.rows_affected() == 1;
        if moved {
            sqlx::query!(
                "UPDATE code_drafts SET state = 'merged' WHERE project_id = $1 AND branch = $2",
                id,
                branch
            )
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            tx.commit().await.map_err(db)?;
        }
        Ok(moved)
    }
    async fn soft_delete(&self, team: Uuid, id: Uuid) -> Result<bool, Error> {
        sqlx::query!("UPDATE code_projects SET deleted_at = now(), purge_after = now() + interval '30 days', updated_at = now() WHERE team_id = $1 AND id = $2 AND deleted_at IS NULL", team, id).execute(&self.pool).await.map_err(db).map(|r| r.rows_affected() == 1)
    }
    // The run-blocked column was added after the table; these two
    // statements are checked at run time.
    async fn set_run_blocked(
        &self,
        team: Uuid,
        id: Uuid,
        reason: Option<&str>,
    ) -> Result<(), Error> {
        sqlx::query(
            "UPDATE code_projects SET run_blocked_reason = $3 \
             WHERE team_id = $1 AND id = $2 AND deleted_at IS NULL",
        )
        .bind(team)
        .bind(id)
        .bind(reason)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }
    async fn lock_builds(&self, id: Uuid) -> Result<Box<dyn std::any::Any + Send>, Error> {
        // A transaction-scoped advisory lock: dropping the guard rolls the
        // transaction back, which releases it even if the holder is
        // cancelled. Only the holder keeps a connection, for the length of
        // one build; a waiter tries, gives its connection back and tries
        // again, because an advisory lock cannot be awaited without one.
        for _ in 0..LOCK_ATTEMPTS {
            let mut tx = self.pool.begin().await.map_err(db)?;
            let held = sqlx::query_scalar::<_, bool>(
                "SELECT pg_try_advisory_xact_lock(hashtextextended($1, 9202))",
            )
            .bind(id.to_string())
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
            if held {
                return Ok(Box::new(tx));
            }
            drop(tx);
            tokio::time::sleep(LOCK_RETRY).await;
        }
        Err(Error::Storage("build lock busy".into()))
    }
    async fn run_blocked(&self, team: Uuid, id: Uuid) -> Result<Option<String>, Error> {
        Ok(sqlx::query_scalar::<_, Option<String>>(
            "SELECT run_blocked_reason FROM code_projects \
             WHERE team_id = $1 AND id = $2 AND deleted_at IS NULL",
        )
        .bind(team)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?
        .flatten())
    }
}
