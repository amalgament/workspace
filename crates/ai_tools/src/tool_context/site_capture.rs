//! Site capture tools (`crates/site_capture`) over this host's own services:
//! the person's team (entity access), files and folders (the document and
//! project tools' services), apps, site projects (code projects), the
//! business's hostnames and public DNS (customer domains), and MacroDB.

use std::sync::Arc;

use documents::domain::create::upload::NewFileUpload;
use entity_access::domain::models::{BotAccessScope, EditAccessLevel, EntityType, ViewAccessLevel};
use entity_access::domain::ports::EntityAccessService;
use macro_user_id::user_id::MacroUserIdStr;
use projects::domain::ports::ProjectService;
use site_capture::domain::ports::{
    AppPage, Apps, CaptureFiles, Created, NewSiteApp, OwnedHosts, OwnershipLookupError,
    ProjectFile, SiteProjects, Teams, WorkspaceError,
};
use uuid::Uuid;
use workspace_apps::domain::ports::AppService;

use super::{
    ToolAppsToolContext, ToolCodeProjectsContext, ToolDocumentToolContext, ToolEntityAccessService,
    ToolProjectToolContext,
};

/// The site capture tools' context.
pub type ToolSiteCaptureToolContext = site_capture::inbound::toolset::SiteCaptureToolContext;

/// Most bytes one commit of an imported site project carries (a commit
/// takes at most 8 MiB).
const MAX_IMPORT_COMMIT_BYTES: usize = 7 * 1024 * 1024;

fn internal(error: impl std::fmt::Debug) -> WorkspaceError {
    WorkspaceError::Internal(rootcause::report!("{error:?}").into_dynamic())
}

/// The person's team, files, folders and apps, as the tools act for them.
struct Workspace {
    entity_access: Arc<ToolEntityAccessService>,
    documents: ToolDocumentToolContext,
    projects: ToolProjectToolContext,
    apps: ToolAppsToolContext,
}

#[async_trait::async_trait]
impl Teams for Workspace {
    async fn team_of(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> Result<Option<Uuid>, WorkspaceError> {
        self.entity_access
            .get_user_team(user)
            .await
            .map(|team| team.map(|team| team.team_id))
            .map_err(internal)
    }
}

#[async_trait::async_trait]
impl CaptureFiles for Workspace {
    async fn create_folder(
        &self,
        user: &MacroUserIdStr<'static>,
        name: &str,
    ) -> Result<String, WorkspaceError> {
        let project = self
            .projects
            .service
            .create_project(
                &model_owner::CreationPrincipal::BotForUser {
                    bot: self.projects.actor,
                    user: user.clone(),
                },
                model::project::request::CreateProjectRequest {
                    name: name.to_owned(),
                    project_parent_id: None,
                },
            )
            .await
            .map_err(internal)?;
        Ok(project.id)
    }

    async fn save(
        &self,
        user: &MacroUserIdStr<'static>,
        folder: Option<&str>,
        name: &str,
        bytes: Vec<u8>,
    ) -> Result<String, WorkspaceError> {
        let project = match folder {
            Some(folder) => Some(
                self.documents
                    .entity_access_service
                    .generate_bot_entity_access_receipt::<EditAccessLevel>(
                        self.documents.actor,
                        BotAccessScope::user(user.clone()),
                        folder,
                        EntityType::Project,
                    )
                    .await
                    .map_err(|_| {
                        WorkspaceError::Refused(
                            "the capture's folder can no longer be edited".to_owned(),
                        )
                    })?,
            ),
            None => None,
        };
        let created = self
            .documents
            .creator
            .upload_file(
                &self.documents.creation_principal(user.clone()),
                NewFileUpload {
                    file_name: name.to_owned(),
                    bytes,
                    project,
                },
            )
            .await
            .map_err(internal)?;
        Ok(created.document_id().to_owned())
    }
}

#[async_trait::async_trait]
impl Apps for Workspace {
    async fn page(
        &self,
        user: &MacroUserIdStr<'static>,
        app: Uuid,
    ) -> Result<AppPage, WorkspaceError> {
        let receipt = self
            .apps
            .entity_access_service
            .generate_entity_access_receipt::<ViewAccessLevel>(
                user,
                None,
                &app.to_string(),
                EntityType::App,
            )
            .await
            .map_err(|_| {
                WorkspaceError::Refused(format!(
                    "No app with id {app} exists that the person can open."
                ))
            })?;
        let detail = self.apps.service.get(receipt).await.map_err(internal)?;
        Ok(AppPage {
            name: detail.name,
            html: detail.source.html,
            css: detail.source.css,
            js: detail.source.js,
            image_hosts: detail.manifest.image_hosts,
        })
    }

    async fn create(
        &self,
        user: &MacroUserIdStr<'static>,
        app: NewSiteApp,
    ) -> Result<Created, WorkspaceError> {
        let name = app.name.clone();
        let detail = self
            .apps
            .service
            .create(
                user.clone(),
                workspace_apps::domain::models::CreateApp {
                    name: app.name,
                    source: workspace_apps::domain::models::AppSource {
                        html: app.html,
                        css: app.css,
                        js: String::new(),
                    },
                    queries: Vec::new(),
                    manifest: workspace_apps::domain::models::AppManifest {
                        image_hosts: app.image_hosts,
                        ..Default::default()
                    },
                    sharing: None,
                    note: Some("Imported from a capture of the site".to_owned()),
                },
            )
            .await
            .map_err(|error| WorkspaceError::Refused(error.to_string()))?;
        Ok(Created {
            id: detail.id,
            mention: Some(workspace_apps::inbound::toolset::mention(detail.id, &name)),
        })
    }
}

/// Code projects of kind site.
struct Projects(Arc<code_projects::domain::service::CodeProjectService>);

#[async_trait::async_trait]
impl SiteProjects for Projects {
    async fn create(
        &self,
        user: &MacroUserIdStr<'static>,
        team: Uuid,
        name: &str,
        files: Vec<ProjectFile>,
    ) -> Result<Created, WorkspaceError> {
        let by = user.as_ref();
        let project = self
            .0
            .create(
                team,
                by,
                code_projects::domain::models::ProjectKind::Site,
                name,
            )
            .await
            .map_err(|error| WorkspaceError::Refused(error.to_string()))?;

        // A commit holds at most 8 MiB, so the site lands in as many commits
        // as it needs, each on the last.
        let mut head = project.head_sha.clone();
        let mut batch: Vec<code_projects::domain::models::FileChange> = Vec::new();
        let mut size = 0usize;
        let mut batches = Vec::new();
        for file in files {
            if size + file.bytes.len() > MAX_IMPORT_COMMIT_BYTES && !batch.is_empty() {
                batches.push(std::mem::take(&mut batch));
                size = 0;
            }
            size += file.bytes.len();
            batch.push(code_projects::domain::models::FileChange {
                path: file.path,
                content: Some(file.bytes),
            });
        }
        if !batch.is_empty() {
            batches.push(batch);
        }
        for changes in batches {
            let sha = self
                .0
                .write_and_commit(
                    team,
                    project.id,
                    by,
                    &project.default_branch,
                    head.as_deref(),
                    &changes,
                    "Import the site from its capture",
                    "chat",
                )
                .await
                .map_err(|error| WorkspaceError::Refused(error.to_string()))?;
            head = Some(sha);
        }
        Ok(Created {
            id: project.id,
            mention: None,
        })
    }
}

/// The business's live hostnames and public DNS.
struct Hosts {
    repo: customer_domains::outbound::pg_domain_repo::PgDomainRepo,
    dns: customer_domains::outbound::dns_over_https::DnsOverHttps,
}

#[async_trait::async_trait]
impl OwnedHosts for Hosts {
    async fn live_hostnames(&self, team: Uuid) -> Result<Vec<String>, OwnershipLookupError> {
        use customer_domains::domain::ports::DomainRepo;
        let records =
            self.repo.for_team(team).await.map_err(|error| {
                OwnershipLookupError(rootcause::Report::new(error).into_dynamic())
            })?;
        Ok(records
            .into_iter()
            .filter(|record| record.state == customer_domains::domain::models::DomainState::Active)
            .map(|record| record.hostname.as_str().to_owned())
            .collect())
    }

    async fn txt(&self, name: &str) -> Result<Vec<String>, OwnershipLookupError> {
        use customer_domains::domain::ports::Dns;
        self.dns.txt(name).await.map_err(OwnershipLookupError)
    }
}

/// Build the site capture tools. Off (every call says so) unless the
/// `BROWSER_RUN_*` settings are present; see `crates/site_capture/AGENTS.md`.
pub fn build_site_capture_tool_context(
    pool: sqlx::PgPool,
    documents: &ToolDocumentToolContext,
    projects: &ToolProjectToolContext,
    apps: &ToolAppsToolContext,
    code_projects: &ToolCodeProjectsContext,
) -> anyhow::Result<ToolSiteCaptureToolContext> {
    let Some(settings) = site_capture::outbound::browser_run::BrowserRunSettings::from_env() else {
        return Ok(ToolSiteCaptureToolContext::default());
    };
    let workspace = Arc::new(Workspace {
        entity_access: documents.entity_access_service.clone(),
        documents: documents.clone(),
        projects: projects.clone(),
        apps: apps.clone(),
    });
    let ports = site_capture::domain::service::SiteCapturePorts {
        browser: Arc::new(site_capture::outbound::browser_run::BrowserRun::new(
            settings,
        )?),
        web: Arc::new(site_capture::outbound::public_web::PublicWebFetch::new()?),
        teams: workspace.clone(),
        files: workspace.clone(),
        apps: workspace,
        projects: code_projects
            .service
            .clone()
            .map(|service| Arc::new(Projects(service)) as Arc<dyn SiteProjects>),
        hosts: Arc::new(Hosts {
            repo: customer_domains::outbound::pg_domain_repo::PgDomainRepo::new(pool.clone()),
            dns: customer_domains::outbound::dns_over_https::DnsOverHttps::new(
                customer_domains::outbound::dns_over_https::RESOLVER,
            )?,
        }),
        store: Arc::new(site_capture::outbound::pg_store::PgCaptureStore::new(pool)),
    };
    Ok(ToolSiteCaptureToolContext {
        service: Some(Arc::new(site_capture::domain::service::SiteCaptures::new(
            ports,
            site_capture::domain::limits::Limits::default(),
        ))),
    })
}
