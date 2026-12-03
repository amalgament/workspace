//! Postgres dashboards: `dashboard_entities` rows, with grants written
//! through `entity_access_db_utils` in the same transaction.

#[cfg(test)]
mod test;

use entity_access::domain::models::AccessLevel;
use entity_access_db_utils::EntityAccessSourceType;
use macro_user_id::user_id::MacroUserIdStr;
use model_entity::EntityType;
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::models::{Dashboard, DashboardSharing, WIDGETS_VERSION, Widget};
use crate::domain::ports::{DashboardRepo, StoredDashboard};

/// What a dashboard team grant gives: viewing.
const TEAM_LEVEL: AccessLevel = AccessLevel::View;

/// Why the Postgres dashboards adapter failed.
#[derive(Debug, thiserror::Error)]
pub enum PgDashboardError {
    /// The database failed.
    #[error("dashboard storage failed")]
    Database(#[from] sqlx::Error),
    /// A stored widget list could not be read or written.
    #[error("stored widgets are malformed")]
    Widgets(#[from] serde_json::Error),
    /// A stored widget list has a version this code does not know.
    #[error("stored widgets have unknown version {0}")]
    UnknownVersion(i16),
    /// A stored owner id is not a user id.
    #[error("stored owner is not a user id")]
    Owner,
}

/// The Postgres dashboards repository.
#[derive(Debug, Clone)]
pub struct PgDashboardRepo {
    pool: PgPool,
}

impl PgDashboardRepo {
    /// The repository over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

struct Row {
    id: Uuid,
    team_id: Option<Uuid>,
    name: String,
    user_id: String,
    widgets_version: i16,
    widgets: serde_json::Value,
    created_at: chrono::DateTime<chrono::Utc>,
    updated_at: chrono::DateTime<chrono::Utc>,
}

impl Row {
    fn into_dashboard(self) -> Result<Dashboard, PgDashboardError> {
        if self.widgets_version != WIDGETS_VERSION {
            return Err(PgDashboardError::UnknownVersion(self.widgets_version));
        }
        Ok(Dashboard {
            id: self.id,
            name: self.name,
            user_id: MacroUserIdStr::try_from(self.user_id).map_err(|_| PgDashboardError::Owner)?,
            team_id: self.team_id,
            widgets: serde_json::from_value(self.widgets)?,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

impl DashboardRepo for PgDashboardRepo {
    type Err = PgDashboardError;

    async fn create(
        &self,
        dashboard: &Dashboard,
        sharing: DashboardSharing,
    ) -> Result<(), Self::Err> {
        let widgets = serde_json::to_value(&dashboard.widgets)?;
        let mut transaction = self.pool.begin().await?;
        sqlx::query!(
            "INSERT INTO dashboard_entities (id, team_id, name, user_id, widgets_version, widgets, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            dashboard.id,
            dashboard.team_id,
            &dashboard.name,
            dashboard.user_id.as_ref(),
            WIDGETS_VERSION,
            widgets,
            dashboard.created_at,
            dashboard.updated_at,
        )
        .execute(&mut *transaction)
        .await?;
        entity_access_db_utils::insert_entity_access_row(
            &mut transaction,
            &dashboard.id,
            EntityType::Dashboard,
            dashboard.user_id.as_ref(),
            EntityAccessSourceType::User,
            AccessLevel::Owner,
        )
        .await?;
        if let (DashboardSharing::Team, Some(team_id)) = (sharing, dashboard.team_id) {
            entity_access_db_utils::team_share::upsert_direct(
                &mut transaction,
                &dashboard.id,
                EntityType::Dashboard,
                team_id,
                TEAM_LEVEL,
            )
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    async fn get(&self, id: Uuid) -> Result<Option<StoredDashboard>, Self::Err> {
        let Some(row) = sqlx::query_as!(
            Row,
            "SELECT id, team_id, name, user_id, widgets_version, widgets, created_at, updated_at
             FROM dashboard_entities WHERE id = $1",
            id,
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
                    EntityType::Dashboard,
                    team_id,
                )
                .await?
                .is_some()
            }
            None => false,
        };
        Ok(Some(StoredDashboard {
            dashboard: row.into_dashboard()?,
            sharing: if shared {
                DashboardSharing::Team
            } else {
                DashboardSharing::Private
            },
        }))
    }

    async fn list(&self, ids: &[Uuid]) -> Result<Vec<Dashboard>, Self::Err> {
        sqlx::query_as!(
            Row,
            "SELECT id, team_id, name, user_id, widgets_version, widgets, created_at, updated_at
             FROM dashboard_entities WHERE id = ANY($1)",
            ids,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(Row::into_dashboard)
        .collect()
    }

    async fn update(
        &self,
        id: Uuid,
        name: Option<&str>,
        widgets: Option<&[Widget]>,
    ) -> Result<bool, Self::Err> {
        let widgets = widgets.map(serde_json::to_value).transpose()?;
        let result = sqlx::query!(
            "UPDATE dashboard_entities
             SET name = COALESCE($2, name), widgets = COALESCE($3, widgets), updated_at = now()
             WHERE id = $1",
            id,
            name,
            widgets,
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    async fn set_sharing(
        &self,
        id: Uuid,
        team_id: Uuid,
        sharing: DashboardSharing,
    ) -> Result<(), Self::Err> {
        let mut connection = self.pool.acquire().await?;
        match sharing {
            DashboardSharing::Team => {
                entity_access_db_utils::team_share::upsert_direct(
                    &mut connection,
                    &id,
                    EntityType::Dashboard,
                    team_id,
                    TEAM_LEVEL,
                )
                .await?;
            }
            DashboardSharing::Private => {
                entity_access_db_utils::team_share::delete_direct(
                    &mut connection,
                    &id,
                    EntityType::Dashboard,
                    team_id,
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn delete(&self, id: Uuid) -> Result<bool, Self::Err> {
        // The cleanup trigger deletes the dashboard's grants with it.
        let result = sqlx::query!("DELETE FROM dashboard_entities WHERE id = $1", id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() == 1)
    }
}
