//! The apps publishing reads, over the apps repository port.

use std::sync::Arc;

use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;
use workspace_apps::domain::models::{App, AppManifest, AppVersion};
use workspace_apps::domain::ports::AppRepo;

use crate::domain::ports::PublishableApps;

/// [`PublishableApps`] over any apps repository.
pub struct StoredApps<Repo>(pub Arc<Repo>);

impl<Repo> Clone for StoredApps<Repo> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

fn report(error: impl std::error::Error + Send + Sync + 'static) -> rootcause::Report {
    rootcause::Report::new(error).into_dynamic()
}

impl<Repo: AppRepo> PublishableApps for StoredApps<Repo> {
    async fn app(&self, app_id: Uuid) -> Result<Option<App>, rootcause::Report> {
        Ok(self
            .0
            .get(app_id)
            .await
            .map_err(report)?
            .map(|stored| stored.app))
    }

    async fn version(
        &self,
        app_id: Uuid,
        version: i32,
    ) -> Result<Option<AppVersion>, rootcause::Report> {
        self.0.get_version(app_id, version).await.map_err(report)
    }

    async fn versions(&self, app_id: Uuid) -> Result<Vec<AppVersion>, rootcause::Report> {
        self.0.list_versions(app_id).await.map_err(report)
    }

    async fn consent(
        &self,
        app_id: Uuid,
        user: &MacroUserIdStr<'static>,
    ) -> Result<Option<AppManifest>, rootcause::Report> {
        self.0.get_consent(app_id, user).await.map_err(report)
    }
}
