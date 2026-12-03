//! A team's code projects as a sandboxed coder's source.
//!
//! One adapter for two ports. The harness asks it which project a session
//! opens on ([`CodeProjectWorkspaces`]); the egress asks it for read-only git
//! to that project ([`CodeProjectGit`]). Both resolve the session owner's
//! team the way the code project routes do, and pass that team to every
//! lookup, so a project of another team is never found, let alone read.
//!
//! The egress is composed before code projects are, so this is filled once
//! they exist ([`CodeProjectSources::install`]). Until then, and for good
//! with code projects off, it answers as if no project existed.

use std::sync::{Arc, OnceLock};

use agent_egress::domain::error::EgressError;
use agent_egress::domain::model::UpstreamCall;
use agent_egress::domain::ports::CodeProjectGit;
use agent_harness::domain::ports::{CodeProjectChoice, CodeProjectWorkspaces};
use code_projects::domain::models::{CodeProject, CodeProjectError};
use code_projects::domain::service::CodeProjectService;
use code_projects::inbound::axum_router::ProjectTeamLookup;
use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;

#[cfg(test)]
mod test;

/// The username Artifacts expects beside a repo token on git over HTTPS,
/// the same one the code project git writer presents.
const ARTIFACTS_GIT_USERNAME: &str = "token";

/// Filled once code projects are composed.
#[derive(Default)]
pub(crate) struct CodeProjectSources {
    wired: OnceLock<(Arc<CodeProjectService>, Arc<dyn ProjectTeamLookup>)>,
}

impl CodeProjectSources {
    /// Hand over the composed service and team lookup. The first call wins.
    pub(crate) fn install(
        &self,
        service: Arc<CodeProjectService>,
        teams: Arc<dyn ProjectTeamLookup>,
    ) {
        if self.wired.set((service, teams)).is_err() {
            tracing::warn!("code project sources were already installed");
        }
    }

    /// The service and `owner`'s team, or `None` when code projects are off
    /// here or the owner has no team.
    async fn scope(
        &self,
        owner: &MacroUserIdStr<'static>,
    ) -> Result<Option<(&Arc<CodeProjectService>, Uuid)>, CodeProjectError> {
        let Some((service, teams)) = self.wired.get() else {
            return Ok(None);
        };
        Ok(teams.caller_team(owner).await?.map(|team| (service, team)))
    }
}

fn choice(project: &CodeProject) -> CodeProjectChoice {
    CodeProjectChoice {
        id: project.id,
        name: project.name.clone(),
    }
}

#[async_trait::async_trait]
impl CodeProjectWorkspaces for CodeProjectSources {
    async fn project(
        &self,
        owner: &MacroUserIdStr<'static>,
        project: Uuid,
    ) -> anyhow::Result<Option<CodeProjectChoice>> {
        let Some((service, team)) = self.scope(owner).await? else {
            return Ok(None);
        };
        match service.get(team, project).await {
            Ok(found) => Ok(Some(choice(&found))),
            Err(CodeProjectError::NotFound) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    async fn default_project(
        &self,
        owner: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Option<CodeProjectChoice>> {
        let Some((service, team)) = self.scope(owner).await? else {
            return Ok(None);
        };
        Ok(match service.list(team).await?.as_slice() {
            [only] => Some(choice(only)),
            _ => None,
        })
    }
}

#[async_trait::async_trait]
impl CodeProjectGit for CodeProjectSources {
    async fn read_access(
        &self,
        owner: &MacroUserIdStr<'static>,
        project: Uuid,
    ) -> Result<UpstreamCall, EgressError> {
        let scope = self.scope(owner).await.map_err(|error| {
            EgressError::Internal(rootcause::report!(
                "could not read the session owner's team: {error}"
            ))
        })?;
        let (service, team) = scope.ok_or(EgressError::CodeProjectUnavailable)?;
        let (remote, token) = match service.git_read_access(team, project).await {
            Ok(access) => access,
            Err(CodeProjectError::NotFound) => return Err(EgressError::CodeProjectUnavailable),
            // The error names what failed, never the token.
            Err(error) => {
                return Err(EgressError::Upstream(rootcause::report!(
                    "could not mint code project read access: {error}"
                )));
            }
        };
        // The service appends the git endpoint, so the base must end in `/`.
        let base = if remote.ends_with('/') {
            remote
        } else {
            format!("{remote}/")
        };
        let url = url::Url::parse(&base).map_err(|_| {
            EgressError::Internal(rootcause::report!("a code project remote is not a url"))
        })?;
        UpstreamCall::basic(url, ARTIFACTS_GIT_USERNAME, token.secret.as_str())
    }
}
