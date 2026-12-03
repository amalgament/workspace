//! Lists of what a caller can reach, one per kind: the caller's own grants
//! plus what the support full access rule adds.

use macro_user_id::{lowercased::Lowercase, user_id::MacroUserId};
use tracing::Level;
use uuid::Uuid;

use super::EntityAccessServiceImpl;
use crate::domain::{
    models::{AccessError, AccessLevel, EntityType},
    ports::{
        AccessRepository, AccessibleApps, AccessibleDashboards, AccessibleDatabases,
        AccessibleForms, AccessiblePipelines, AccessibleWorkers, ScheduledActionGrants,
    },
};

impl<R> AccessibleDatabases for EntityAccessServiceImpl<R>
where
    R: AccessRepository,
{
    #[tracing::instrument(err(level = Level::DEBUG), skip(self, user_id))]
    async fn accessible_databases(
        &self,
        user_id: &MacroUserId<Lowercase<'_>>,
    ) -> Result<Vec<(Uuid, AccessLevel)>, AccessError> {
        let grants = self.repo.list_database_access(user_id).await?;
        self.with_support_full_access_list(grants, user_id, EntityType::Database)
            .await
    }
}

impl<R> AccessibleForms for EntityAccessServiceImpl<R>
where
    R: AccessRepository,
{
    #[tracing::instrument(err(level = Level::DEBUG), skip(self, user_id))]
    async fn accessible_forms(
        &self,
        user_id: &MacroUserId<Lowercase<'_>>,
    ) -> Result<Vec<(Uuid, AccessLevel)>, AccessError> {
        let grants = self.repo.list_form_access(user_id).await?;
        self.with_support_full_access_list(grants, user_id, EntityType::Form)
            .await
    }
}

impl<R: AccessRepository> ScheduledActionGrants for EntityAccessServiceImpl<R> {
    async fn accessible_scheduled_action_ids(
        &self,
        user_id: &MacroUserId<Lowercase<'_>>,
    ) -> Result<Vec<Uuid>, AccessError> {
        let mut ids = self.repo.accessible_scheduled_action_ids(user_id).await?;
        for id in self
            .support_full_access_listed(user_id, EntityType::ScheduledAction)
            .await?
        {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        Ok(ids)
    }
}

impl<R: AccessRepository> AccessibleDashboards for EntityAccessServiceImpl<R> {
    async fn accessible_dashboards(
        &self,
        user_id: &MacroUserId<Lowercase<'_>>,
    ) -> Result<Vec<(Uuid, AccessLevel)>, AccessError> {
        let grants = self.repo.list_dashboard_access(user_id).await?;
        self.with_support_full_access_list(grants, user_id, EntityType::Dashboard)
            .await
    }
}

impl<R: AccessRepository> AccessibleWorkers for EntityAccessServiceImpl<R> {
    async fn accessible_workers(
        &self,
        user_id: &MacroUserId<Lowercase<'_>>,
    ) -> Result<Vec<(Uuid, AccessLevel)>, AccessError> {
        let grants = self.repo.list_worker_access(user_id).await?;
        self.with_support_full_access_list(grants, user_id, EntityType::Worker)
            .await
    }
}

impl<R: AccessRepository> AccessibleApps for EntityAccessServiceImpl<R> {
    async fn accessible_apps(
        &self,
        user_id: &MacroUserId<Lowercase<'_>>,
    ) -> Result<Vec<(Uuid, AccessLevel)>, AccessError> {
        let grants = self.repo.list_app_access(user_id).await?;
        self.with_support_full_access_list(grants, user_id, EntityType::App)
            .await
    }
}

impl<R: AccessRepository> AccessiblePipelines for EntityAccessServiceImpl<R> {
    async fn accessible_pipelines(
        &self,
        user_id: &MacroUserId<Lowercase<'_>>,
    ) -> Result<Vec<(Uuid, AccessLevel)>, AccessError> {
        let grants = self.repo.list_pipeline_access(user_id).await?;
        self.with_support_full_access_list(grants, user_id, EntityType::CrmPipeline)
            .await
    }

    // Upstream's bulk read, as upstream wrote it. It does not add support full
    // access, so a support seat gets fewer pipelines here, never more.
    async fn pipelines_access(
        &self,
        user_id: &MacroUserId<Lowercase<'_>>,
        ids: &[Uuid],
    ) -> Result<std::collections::HashMap<Uuid, AccessLevel>, AccessError> {
        self.repo.get_pipelines_access(ids, user_id).await
    }
}
