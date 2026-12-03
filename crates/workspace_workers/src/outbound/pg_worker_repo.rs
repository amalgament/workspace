//! Postgres workers: `worker_entities` and `worker_versions` rows, with
//! grants written through `entity_access_db_utils` in the same transaction.

#[cfg(test)]
mod test;

use entity_access::domain::models::AccessLevel;
use entity_access_db_utils::EntityAccessSourceType;
use macro_user_id::user_id::MacroUserIdStr;
use model_entity::EntityType;
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::models::{
    SOURCE_VERSION, VersionOrigin, Worker, WorkerConsent, WorkerSharing, WorkerVersion,
};
use crate::domain::ports::{StoredWorker, WorkerRepo};

/// What a worker team grant gives: opening and running it as oneself, not
/// changing it.
const TEAM_LEVEL: AccessLevel = AccessLevel::View;

/// Why the Postgres workers adapter failed.
#[derive(Debug, thiserror::Error)]
pub enum PgWorkerError {
    /// The database failed.
    #[error("worker storage failed")]
    Database(#[from] sqlx::Error),
    /// A stored manifest could not be read or written.
    #[error("stored worker manifest is malformed")]
    Manifest(#[from] serde_json::Error),
    /// A stored version has a source format this code does not know.
    #[error("stored worker source has unknown version {0}")]
    UnknownVersion(i16),
    /// A stored owner id is not a user id.
    #[error("stored owner is not a user id")]
    Owner,
}

/// The Postgres workers repository.
#[derive(Debug, Clone)]
pub struct PgWorkerRepo {
    pool: PgPool,
}

impl PgWorkerRepo {
    /// The repository over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

struct WorkerRow {
    id: Uuid,
    team_id: Option<Uuid>,
    name: String,
    user_id: String,
    current_version: i32,
    created_at: chrono::DateTime<chrono::Utc>,
    updated_at: chrono::DateTime<chrono::Utc>,
}

impl WorkerRow {
    fn into_worker(self) -> Result<Worker, PgWorkerError> {
        Ok(Worker {
            id: self.id,
            name: self.name,
            user_id: MacroUserIdStr::try_from(self.user_id).map_err(|_| PgWorkerError::Owner)?,
            team_id: self.team_id,
            current_version: self.current_version,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

struct VersionRow {
    version: i32,
    source_version: i16,
    source: String,
    manifest: serde_json::Value,
    note: String,
    created_by: String,
    created_at: chrono::DateTime<chrono::Utc>,
}

impl VersionRow {
    fn into_version(self) -> Result<WorkerVersion, PgWorkerError> {
        if self.source_version != SOURCE_VERSION {
            return Err(PgWorkerError::UnknownVersion(self.source_version));
        }
        Ok(WorkerVersion {
            version: self.version,
            source: self.source,
            manifest: serde_json::from_value(self.manifest)?,
            note: self.note,
            created_by: self.created_by,
            created_at: self.created_at,
        })
    }
}

async fn insert_version(
    connection: &mut sqlx::PgConnection,
    id: Uuid,
    version: &WorkerVersion,
) -> Result<(), PgWorkerError> {
    sqlx::query!(
        "INSERT INTO worker_versions
             (worker_id, version, source_version, source, manifest, note, created_by, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        id,
        version.version,
        SOURCE_VERSION,
        version.source,
        serde_json::to_value(&version.manifest)?,
        version.note,
        version.created_by,
        version.created_at,
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// Record where a just-inserted version came from. The columns were added
/// after the table, so these statements are checked at run time.
async fn set_origin(
    connection: &mut sqlx::PgConnection,
    id: Uuid,
    version: i32,
    origin: &VersionOrigin,
) -> Result<(), PgWorkerError> {
    sqlx::query(
        "UPDATE worker_versions SET commit_sha = $3, bundle_sha256 = $4
         WHERE worker_id = $1 AND version = $2",
    )
    .bind(id)
    .bind(version)
    .bind(&origin.commit_sha)
    .bind(&origin.bundle_sha256)
    .execute(connection)
    .await?;
    Ok(())
}

impl PgWorkerRepo {
    async fn create_in(
        &self,
        worker: &Worker,
        first: &WorkerVersion,
        sharing: WorkerSharing,
        project: Option<(Uuid, &VersionOrigin)>,
    ) -> Result<(), PgWorkerError> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query!(
            "INSERT INTO worker_entities
                 (id, team_id, name, user_id, current_version, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
            worker.id,
            worker.team_id,
            worker.name,
            worker.user_id.as_ref(),
            first.version,
            worker.created_at,
            worker.updated_at,
        )
        .execute(&mut *transaction)
        .await?;
        insert_version(&mut transaction, worker.id, first).await?;
        entity_access_db_utils::insert_entity_access_row(
            &mut transaction,
            &worker.id,
            EntityType::Worker,
            worker.user_id.as_ref(),
            EntityAccessSourceType::User,
            AccessLevel::Owner,
        )
        .await?;
        if let (WorkerSharing::Team, Some(team_id)) = (sharing, worker.team_id) {
            entity_access_db_utils::team_share::upsert_direct(
                &mut transaction,
                &worker.id,
                EntityType::Worker,
                team_id,
                TEAM_LEVEL,
            )
            .await?;
        }
        if let Some((project_id, origin)) = project {
            sqlx::query("UPDATE worker_entities SET project_id = $2 WHERE id = $1")
                .bind(worker.id)
                .bind(project_id)
                .execute(&mut *transaction)
                .await?;
            set_origin(&mut transaction, worker.id, first.version, origin).await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    async fn add_version_in(
        &self,
        id: Uuid,
        version: &WorkerVersion,
        origin: Option<&VersionOrigin>,
    ) -> Result<bool, PgWorkerError> {
        let mut transaction = self.pool.begin().await?;
        // Moving the pointer first locks the worker row, so two edits from
        // the same base cannot both land.
        let moved = sqlx::query!(
            "UPDATE worker_entities SET current_version = $2, updated_at = now()
             WHERE id = $1 AND current_version = $2 - 1",
            id,
            version.version
        )
        .execute(&mut *transaction)
        .await?;
        if moved.rows_affected() != 1 {
            return Ok(false);
        }
        insert_version(&mut transaction, id, version).await?;
        if let Some(origin) = origin {
            set_origin(&mut transaction, id, version.version, origin).await?;
        }
        transaction.commit().await?;
        Ok(true)
    }
}

impl WorkerRepo for PgWorkerRepo {
    type Err = PgWorkerError;

    async fn create(
        &self,
        worker: &Worker,
        first: &WorkerVersion,
        sharing: WorkerSharing,
    ) -> Result<(), Self::Err> {
        self.create_in(worker, first, sharing, None).await
    }

    async fn create_for_project(
        &self,
        worker: &Worker,
        first: &WorkerVersion,
        project_id: Uuid,
        origin: &VersionOrigin,
    ) -> Result<(), Self::Err> {
        self.create_in(
            worker,
            first,
            WorkerSharing::Private,
            Some((project_id, origin)),
        )
        .await
    }

    async fn add_project_version(
        &self,
        id: Uuid,
        version: &WorkerVersion,
        origin: &VersionOrigin,
    ) -> Result<bool, Self::Err> {
        self.add_version_in(id, version, Some(origin)).await
    }

    async fn worker_of_project(&self, project_id: Uuid) -> Result<Option<Uuid>, Self::Err> {
        Ok(sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM worker_entities WHERE project_id = $1 ORDER BY created_at LIMIT 1",
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn project_deleted(&self, project_id: Uuid) -> Result<bool, Self::Err> {
        // A read of the projects' own table: the one fact a run needs from
        // it, and reading it here keeps a restored project running again
        // with nothing to sync.
        Ok(sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM code_projects WHERE id = $1 AND deleted_at IS NOT NULL)",
        )
        .bind(project_id)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn version_origin(
        &self,
        id: Uuid,
        version: i32,
    ) -> Result<Option<VersionOrigin>, Self::Err> {
        let row = sqlx::query_as::<_, (Option<String>, Option<String>)>(
            "SELECT commit_sha, bundle_sha256 FROM worker_versions
             WHERE worker_id = $1 AND version = $2",
        )
        .bind(id)
        .bind(version)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.and_then(|(commit_sha, bundle_sha256)| {
            Some(VersionOrigin {
                commit_sha: commit_sha?,
                bundle_sha256: bundle_sha256?,
            })
        }))
    }

    async fn get(&self, id: Uuid) -> Result<Option<StoredWorker>, Self::Err> {
        let Some(row) = sqlx::query_as!(
            WorkerRow,
            "SELECT id, team_id, name, user_id, current_version, created_at, updated_at
             FROM worker_entities WHERE id = $1",
            id
        )
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        let shared = match row.team_id {
            Some(team_id) => {
                let mut connection = self.pool.acquire().await?;
                entity_access_db_utils::team_share::direct_level(
                    &mut connection,
                    &id,
                    EntityType::Worker,
                    team_id,
                )
                .await?
                .is_some()
            }
            None => false,
        };
        let project_id = sqlx::query_scalar::<_, Option<Uuid>>(
            "SELECT project_id FROM worker_entities WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .flatten();
        let webhook = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM worker_webhooks
                             WHERE worker_id = $1 AND revoked_at IS NULL) AS "live!""#,
            id
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(Some(StoredWorker {
            project_id,
            webhook,
            worker: row.into_worker()?,
            sharing: if shared {
                WorkerSharing::Team
            } else {
                WorkerSharing::Private
            },
        }))
    }

    async fn get_version(
        &self,
        id: Uuid,
        version: i32,
    ) -> Result<Option<WorkerVersion>, Self::Err> {
        sqlx::query_as!(
            VersionRow,
            "SELECT version, source_version, source, manifest, note, created_by, created_at
             FROM worker_versions WHERE worker_id = $1 AND version = $2",
            id,
            version
        )
        .fetch_optional(&self.pool)
        .await?
        .map(VersionRow::into_version)
        .transpose()
    }

    async fn list(&self, ids: &[Uuid]) -> Result<Vec<Worker>, Self::Err> {
        sqlx::query_as!(
            WorkerRow,
            "SELECT id, team_id, name, user_id, current_version, created_at, updated_at
             FROM worker_entities WHERE id = ANY($1)",
            ids
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(WorkerRow::into_worker)
        .collect()
    }

    async fn list_versions(&self, id: Uuid) -> Result<Vec<WorkerVersion>, Self::Err> {
        sqlx::query_as!(
            VersionRow,
            "SELECT version, source_version, source, manifest, note, created_by, created_at
             FROM worker_versions WHERE worker_id = $1 ORDER BY version DESC",
            id
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(VersionRow::into_version)
        .collect()
    }

    async fn add_version(&self, id: Uuid, version: &WorkerVersion) -> Result<bool, Self::Err> {
        self.add_version_in(id, version, None).await
    }

    async fn send_limit(&self, id: Uuid) -> Result<Option<i32>, Self::Err> {
        Ok(sqlx::query_scalar!(
            "SELECT daily_send_limit FROM worker_entities WHERE id = $1",
            id
        )
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn set_send_limit(&self, id: Uuid, limit: i32) -> Result<bool, Self::Err> {
        let result = sqlx::query!(
            "UPDATE worker_entities SET daily_send_limit = $2, updated_at = now() WHERE id = $1",
            id,
            limit
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    async fn rename(&self, id: Uuid, name: &str) -> Result<bool, Self::Err> {
        let result = sqlx::query!(
            "UPDATE worker_entities SET name = $2, updated_at = now() WHERE id = $1",
            id,
            name
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    async fn set_sharing(
        &self,
        id: Uuid,
        team_id: Uuid,
        sharing: WorkerSharing,
    ) -> Result<(), Self::Err> {
        let mut connection = self.pool.acquire().await?;
        match sharing {
            WorkerSharing::Team => {
                entity_access_db_utils::team_share::upsert_direct(
                    &mut connection,
                    &id,
                    EntityType::Worker,
                    team_id,
                    TEAM_LEVEL,
                )
                .await?;
            }
            WorkerSharing::Private => {
                entity_access_db_utils::team_share::delete_direct(
                    &mut connection,
                    &id,
                    EntityType::Worker,
                    team_id,
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn delete(&self, id: Uuid) -> Result<bool, Self::Err> {
        // Versions, consents and runs cascade; the cleanup trigger deletes
        // the grants.
        let result = sqlx::query!("DELETE FROM worker_entities WHERE id = $1", id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() == 1)
    }

    async fn get_consent(
        &self,
        id: Uuid,
        user: &MacroUserIdStr<'_>,
    ) -> Result<Option<WorkerConsent>, Self::Err> {
        let Some(row) = sqlx::query!(
            "SELECT manifest, approved_version FROM worker_consents
             WHERE worker_id = $1 AND user_id = $2",
            id,
            user.as_ref()
        )
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        Ok(Some(WorkerConsent {
            rights: serde_json::from_value(row.manifest)?,
            approved_version: row.approved_version,
        }))
    }

    async fn set_consent(
        &self,
        id: Uuid,
        user: &MacroUserIdStr<'_>,
        consent: &WorkerConsent,
    ) -> Result<(), Self::Err> {
        sqlx::query!(
            "INSERT INTO worker_consents (worker_id, user_id, manifest, approved_version)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (worker_id, user_id)
             DO UPDATE SET manifest = EXCLUDED.manifest,
                           approved_version = EXCLUDED.approved_version,
                           granted_at = now()",
            id,
            user.as_ref(),
            serde_json::to_value(&consent.rights)?,
            consent.approved_version,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn paused(&self, team_id: Uuid) -> Result<bool, Self::Err> {
        Ok(sqlx::query_scalar!(
            "SELECT paused FROM worker_team_controls WHERE team_id = $1",
            team_id
        )
        .fetch_optional(&self.pool)
        .await?
        .unwrap_or(false))
    }

    async fn set_paused(
        &self,
        team_id: Uuid,
        paused: bool,
        by: &MacroUserIdStr<'_>,
    ) -> Result<(), Self::Err> {
        sqlx::query!(
            "INSERT INTO worker_team_controls (team_id, paused, changed_by) VALUES ($1, $2, $3)
             ON CONFLICT (team_id)
             DO UPDATE SET paused = EXCLUDED.paused, changed_by = EXCLUDED.changed_by,
                           changed_at = now()",
            team_id,
            paused,
            by.as_ref()
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn database_on_team(&self, database: Uuid, team: Uuid) -> Result<bool, Self::Err> {
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS (
                 SELECT 1 FROM database_entities d
                 JOIN team_user t ON t.user_id = d.user_id
                 WHERE d.database_id = $1 AND t.team_id = $2 AND d.trashed_at IS NULL
               ) AS "on_team!""#,
            database,
            team
        )
        .fetch_one(&self.pool)
        .await?)
    }

    async fn is_support_seat(&self, user: &MacroUserIdStr<'_>) -> Result<bool, Self::Err> {
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM amalgament_staff_seat WHERE macro_user_id = $1) AS "seat!""#,
            user.as_ref()
        )
        .fetch_one(&self.pool)
        .await?)
    }
}
