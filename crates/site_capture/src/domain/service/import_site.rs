//! ImportSite: a capture as the starting point of an app (one page) or of a
//! code project of kind site (every page, with copies of its assets).

use futures::StreamExt;
use macro_user_id::user_id::MacroUserIdStr;
use url::Url;
use uuid::Uuid;

use super::{CaptureError, SiteCaptures};
use crate::domain::import::{self, MAX_PROJECT_FILE_BYTES};
use crate::domain::models::CaptureId;

/// Most bytes of assets one project import copies.
const MAX_PROJECT_ASSET_BYTES: u64 = 90 * 1024 * 1024;
/// How many asset downloads run at once.
const ASSET_DOWNLOADS: usize = 4;

/// What an import makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportTarget {
    /// A workspace app from one page.
    App {
        /// The page, from 1.
        page: usize,
    },
    /// A code project of kind site from every page.
    SiteProject,
}

/// What the import made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    /// The app or project's id.
    pub id: Uuid,
    /// The tag that links an app in a reply.
    pub mention: Option<String>,
    /// What it will not do as the site did, in plain words.
    pub notes: Vec<String>,
}

impl SiteCaptures {
    /// Import capture `id` as `target`, named `name`.
    #[tracing::instrument(name = "site_capture.import", skip_all, fields(capture_id = %id), err)]
    pub async fn import(
        &self,
        user: &MacroUserIdStr<'static>,
        id: CaptureId,
        target: ImportTarget,
        name: &str,
    ) -> Result<Imported, CaptureError> {
        let team = self.team(user).await?;
        let stored = self
            .ports
            .store
            .full(team, id)
            .await?
            .ok_or(CaptureError::NoCapture(id))?;

        match target {
            ImportTarget::App { page } => {
                let index = page.checked_sub(1).ok_or(CaptureError::NoPage(page))?;
                let import = import::app_from(&stored, index, name)?;
                let created = self.ports.apps.create(user, import.app).await?;
                Ok(Imported {
                    id: created.id,
                    mention: created.mention,
                    notes: import.notes,
                })
            }
            ImportTarget::SiteProject => {
                let projects = self
                    .ports
                    .projects
                    .clone()
                    .ok_or(CaptureError::NoProjects)?;
                let plan = import::project_plan(&stored)?;
                let (copied, mut notes) = self.copy_for_project(&plan.assets).await;
                let files = import::project_files(plan, copied);
                let created = projects.create(user, team, name, files).await?;
                notes.push(
                    "The project holds the site as it rendered, with its own copies of images and \
                     fonts. Publishing a site project on the business's domain is not available \
                     yet; an app can be published."
                        .to_owned(),
                );
                Ok(Imported {
                    id: created.id,
                    mention: None,
                    notes,
                })
            }
        }
    }

    /// Download the assets a project keeps; answers each copy (address,
    /// project path, bytes) and what was left out.
    async fn copy_for_project(
        &self,
        assets: &[(String, String)],
    ) -> (Vec<(String, String, Vec<u8>)>, Vec<String>) {
        let answers = futures::stream::iter(assets.iter().cloned())
            .map(|(url, path)| async move {
                let answer = match Url::parse(&url) {
                    Ok(parsed) => self
                        .ports
                        .web
                        .get(&parsed, MAX_PROJECT_FILE_BYTES)
                        .await
                        .ok(),
                    Err(_) => None,
                };
                (url, path, answer)
            })
            .buffered(ASSET_DOWNLOADS)
            .collect::<Vec<_>>()
            .await;

        let mut copied = Vec::new();
        let mut total = 0u64;
        let mut left_out = 0usize;
        for (url, path, answer) in answers {
            let usable = answer.filter(|file| (200..300).contains(&file.status) && !file.truncated);
            match usable {
                Some(file) if total + file.bytes.len() as u64 <= MAX_PROJECT_ASSET_BYTES => {
                    total += file.bytes.len() as u64;
                    copied.push((url, path, file.bytes));
                }
                _ => left_out += 1,
            }
        }
        let mut notes = Vec::new();
        if left_out > 0 {
            notes.push(format!(
                "{left_out} asset(s) could not be copied (gone, over {} MB, or past the size \
                 limit); those still load from the original site.",
                MAX_PROJECT_FILE_BYTES / (1024 * 1024)
            ));
        }
        (copied, notes)
    }
}
