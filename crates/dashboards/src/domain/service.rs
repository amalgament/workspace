//! The dashboards domain service.
//!
//! Access is two gates, both checked on every read and write: the
//! `entity_access` receipt for the dashboard, and the team rule. A dashboard
//! belongs to its creator's team and only that team's members can render
//! it, so a widget never shows another team's records even to someone the
//! dashboard was shared with directly.

#[cfg(test)]
mod test;

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use chrono::Utc;
use entity_access::domain::models::{
    AccessError, AccessLevel, EditAccessLevel, EntityAccessReceipt, EntityPermission,
    OwnerAccessLevel, RequiredPermission, ViewAccessLevel,
};
use entity_access::domain::ports::{AccessibleDashboards, EntityAccessService};
use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;
use workspace_query::{QueryError, Viewer, WorkspaceQueryService};

use super::models::{
    CreateDashboard, Dashboard, DashboardError, DashboardSharing, DashboardSummary,
    MAX_TITLE_CHARS, MAX_WIDGETS, RenderedDashboard, RenderedWidget, UpdateDashboard, Widget,
    WidgetOutcome,
};
use super::ports::{DashboardRepo, DashboardService, StoredDashboard};

/// The dashboards service over its repository, access checks and the
/// workspace query layer.
pub struct DashboardServiceImpl<Repo, Access, Query> {
    repo: Repo,
    access: Arc<Access>,
    query: Arc<Query>,
}

impl<Repo, Access, Query> DashboardServiceImpl<Repo, Access, Query> {
    /// The service.
    pub fn new(repo: Repo, access: Arc<Access>, query: Arc<Query>) -> Self {
        Self {
            repo,
            access,
            query,
        }
    }
}

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> DashboardError {
    DashboardError::Internal(rootcause::Report::new(error).into_dynamic())
}

fn access_error(error: AccessError) -> DashboardError {
    match error {
        AccessError::Unauthorized | AccessError::UnauthorizedWithMessage(_) => {
            DashboardError::Forbidden
        }
        AccessError::NotFound(_) => DashboardError::NotFound,
        other => DashboardError::Access(other),
    }
}

fn check_title(title: &str, what: &str) -> Result<String, DashboardError> {
    let title = title.trim();
    if title.is_empty() || title.chars().count() > MAX_TITLE_CHARS {
        return Err(DashboardError::Invalid(format!(
            "a {what} title is 1 to {MAX_TITLE_CHARS} characters"
        )));
    }
    Ok(title.to_owned())
}

/// Refuse a widget list that cannot be stored as asked.
fn check_widgets(widgets: Vec<Widget>) -> Result<Vec<Widget>, DashboardError> {
    if widgets.len() > MAX_WIDGETS {
        return Err(DashboardError::Invalid(format!(
            "a dashboard holds at most {MAX_WIDGETS} widgets"
        )));
    }
    let mut ids = HashSet::new();
    widgets
        .into_iter()
        .map(|widget| {
            if !ids.insert(widget.id) {
                return Err(DashboardError::Invalid(format!(
                    "widget {} appears twice",
                    widget.id
                )));
            }
            widget
                .query
                .validate()
                .map_err(|source| DashboardError::InvalidWidget {
                    widget: widget.id,
                    source,
                })?;
            Ok(Widget {
                title: check_title(&widget.title, "widget")?,
                ..widget
            })
        })
        .collect()
}

/// The dashboard id and the authenticated user a receipt names.
fn receipt_parts<P: RequiredPermission>(
    receipt: &EntityAccessReceipt<P>,
) -> Result<(Uuid, MacroUserIdStr<'static>, AccessLevel), DashboardError> {
    let id = receipt
        .entity()
        .entity_id
        .parse::<Uuid>()
        .map_err(|_| DashboardError::NotFound)?;
    // Queries run as a person: bots and internal callers have no viewer.
    let user = receipt
        .acting_user_id()
        .cloned()
        .ok_or(DashboardError::Forbidden)?;
    let level = match receipt.entity_permission() {
        EntityPermission::AccessLevel { access_level } => *access_level,
        _ => return Err(DashboardError::Forbidden),
    };
    Ok((id, user, level))
}

impl<Repo, Access, Query> DashboardServiceImpl<Repo, Access, Query>
where
    Repo: DashboardRepo,
    Access: EntityAccessService + AccessibleDashboards,
    Query: WorkspaceQueryService,
{
    async fn team_of(&self, user: &MacroUserIdStr<'_>) -> Result<Option<Uuid>, DashboardError> {
        Ok(self
            .access
            .get_user_team(user)
            .await
            .map_err(access_error)?
            .map(|team| team.team_id))
    }

    /// The team rule: a team dashboard renders only for that team's
    /// members, a teamless one only for its owner.
    fn on_team(
        dashboard: &Dashboard,
        user: &MacroUserIdStr<'_>,
        viewer_team: Option<Uuid>,
    ) -> bool {
        match dashboard.team_id {
            Some(team) => viewer_team == Some(team),
            None => dashboard.user_id.as_ref() == user.as_ref(),
        }
    }

    /// Load the receipt's dashboard and apply the team rule.
    async fn load<P: RequiredPermission>(
        &self,
        receipt: &EntityAccessReceipt<P>,
    ) -> Result<(StoredDashboard, Viewer, AccessLevel), DashboardError> {
        let (id, user, level) = receipt_parts(receipt)?;
        let stored = self
            .repo
            .get(id)
            .await
            .map_err(internal)?
            .ok_or(DashboardError::NotFound)?;
        let viewer_team = self.team_of(&user).await?;
        if !Self::on_team(&stored.dashboard, &user, viewer_team) {
            return Err(DashboardError::OtherTeam);
        }
        Ok((
            stored,
            Viewer {
                user_id: user,
                team_id: viewer_team,
            },
            level,
        ))
    }

    /// Run every widget as the viewer. One failing widget shows its error
    /// and never fails the others.
    async fn render(
        &self,
        stored: StoredDashboard,
        viewer: &Viewer,
        access: AccessLevel,
    ) -> RenderedDashboard {
        let StoredDashboard { dashboard, sharing } = stored;
        let outcomes = futures::future::join_all(
            dashboard
                .widgets
                .iter()
                .map(|widget| self.query.run(viewer, &widget.query)),
        )
        .await;
        let widgets = dashboard
            .widgets
            .into_iter()
            .zip(outcomes)
            .map(|(widget, outcome)| RenderedWidget {
                outcome: match outcome {
                    Ok(result) => WidgetOutcome::Ready { result },
                    Err(QueryError::Invalid(message)) => WidgetOutcome::Failed { message },
                    Err(error @ QueryError::Listing(_)) => {
                        tracing::error!(error = ?error, widget_id = %widget.id, "widget query failed");
                        WidgetOutcome::Failed {
                            message: "This widget's records could not be read.".to_owned(),
                        }
                    }
                },
                widget,
            })
            .collect();
        RenderedDashboard {
            id: dashboard.id,
            name: dashboard.name,
            owner_id: dashboard.user_id.as_ref().to_owned(),
            team_id: dashboard.team_id,
            sharing,
            access,
            widgets,
            created_at: dashboard.created_at,
            updated_at: dashboard.updated_at,
        }
    }
}

impl<Repo, Access, Query> DashboardService for DashboardServiceImpl<Repo, Access, Query>
where
    Repo: DashboardRepo,
    Access: EntityAccessService + AccessibleDashboards,
    Query: WorkspaceQueryService,
{
    #[tracing::instrument(name = "dashboards.create", skip_all, fields(dashboard_id), err)]
    async fn create(
        &self,
        creator: MacroUserIdStr<'static>,
        request: CreateDashboard,
    ) -> Result<RenderedDashboard, DashboardError> {
        let name = check_title(&request.name, "dashboard")?;
        let team_id = self.team_of(&creator).await?;
        let sharing = request.sharing.unwrap_or(DashboardSharing::Private);
        if sharing == DashboardSharing::Team && team_id.is_none() {
            return Err(DashboardError::NoTeam);
        }
        let now = Utc::now();
        let dashboard = Dashboard {
            id: Uuid::now_v7(),
            name,
            user_id: creator.clone(),
            team_id,
            widgets: Vec::new(),
            created_at: now,
            updated_at: now,
        };
        tracing::Span::current().record("dashboard_id", tracing::field::display(dashboard.id));
        self.repo
            .create(&dashboard, sharing)
            .await
            .map_err(internal)?;
        Ok(RenderedDashboard {
            id: dashboard.id,
            name: dashboard.name,
            owner_id: creator.as_ref().to_owned(),
            team_id,
            sharing,
            access: AccessLevel::Owner,
            widgets: Vec::new(),
            created_at: now,
            updated_at: now,
        })
    }

    #[tracing::instrument(name = "dashboards.get", skip_all, fields(dashboard_id = %receipt.entity().entity_id), err)]
    async fn get(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<RenderedDashboard, DashboardError> {
        let (stored, viewer, access) = self.load(&receipt).await?;
        Ok(self.render(stored, &viewer, access).await)
    }

    #[tracing::instrument(name = "dashboards.update", skip_all, fields(dashboard_id = %receipt.entity().entity_id), err)]
    async fn update(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        request: UpdateDashboard,
    ) -> Result<RenderedDashboard, DashboardError> {
        let (stored, viewer, access) = self.load(&receipt).await?;
        let id = stored.dashboard.id;
        let name = request
            .name
            .as_deref()
            .map(|name| check_title(name, "dashboard"))
            .transpose()?;
        let widgets = request.widgets.map(check_widgets).transpose()?;
        if let Some(sharing) = request.sharing
            && sharing != stored.sharing
        {
            // Sharing is the owner's decision alone.
            if access != AccessLevel::Owner {
                return Err(DashboardError::Forbidden);
            }
            let team_id = stored.dashboard.team_id.ok_or(DashboardError::NoTeam)?;
            self.repo
                .set_sharing(id, team_id, sharing)
                .await
                .map_err(internal)?;
        }
        if (name.is_some() || widgets.is_some())
            && !self
                .repo
                .update(id, name.as_deref(), widgets.as_deref())
                .await
                .map_err(internal)?
        {
            return Err(DashboardError::NotFound);
        }
        let stored = self
            .repo
            .get(id)
            .await
            .map_err(internal)?
            .ok_or(DashboardError::NotFound)?;
        Ok(self.render(stored, &viewer, access).await)
    }

    #[tracing::instrument(name = "dashboards.delete", skip_all, fields(dashboard_id = %receipt.entity().entity_id), err)]
    async fn delete(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
    ) -> Result<(), DashboardError> {
        let (stored, _, _) = self.load(&receipt).await?;
        if !self
            .repo
            .delete(stored.dashboard.id)
            .await
            .map_err(internal)?
        {
            return Err(DashboardError::NotFound);
        }
        Ok(())
    }

    #[tracing::instrument(name = "dashboards.list", skip_all, err)]
    async fn list(
        &self,
        user: MacroUserIdStr<'static>,
    ) -> Result<Vec<DashboardSummary>, DashboardError> {
        let grants: BTreeMap<Uuid, AccessLevel> = self
            .access
            .accessible_dashboards(&user)
            .await
            .map_err(access_error)?
            .into_iter()
            .collect();
        let ids: Vec<Uuid> = grants.keys().copied().collect();
        let viewer_team = self.team_of(&user).await?;
        let mut summaries: Vec<DashboardSummary> = self
            .repo
            .list(&ids)
            .await
            .map_err(internal)?
            .into_iter()
            .filter(|dashboard| Self::on_team(dashboard, &user, viewer_team))
            .filter_map(|dashboard| {
                grants.get(&dashboard.id).map(|access| DashboardSummary {
                    id: dashboard.id,
                    name: dashboard.name,
                    access: *access,
                    updated_at: dashboard.updated_at,
                })
            })
            .collect();
        summaries.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(summaries)
    }
}
