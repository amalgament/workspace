//! What the dashboards service needs from storage, and what it offers.

use entity_access::domain::models::{
    EditAccessLevel, EntityAccessReceipt, OwnerAccessLevel, ViewAccessLevel,
};
use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;

use super::models::{
    CreateDashboard, Dashboard, DashboardError, DashboardSharing, DashboardSummary,
    RenderedDashboard, UpdateDashboard, Widget,
};

/// A stored dashboard with its current sharing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredDashboard {
    /// The dashboard.
    pub dashboard: Dashboard,
    /// Whether its team holds a grant on it.
    pub sharing: DashboardSharing,
}

/// Dashboard persistence. Grants live in `entity_access`, written in the
/// same transaction as the dashboard row.
pub trait DashboardRepo: Send + Sync + 'static {
    /// The adapter's error.
    type Err: std::error::Error + Send + Sync + 'static;

    /// Store a new dashboard, its owner grant and, when shared, its team
    /// grant.
    fn create(
        &self,
        dashboard: &Dashboard,
        sharing: DashboardSharing,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// One dashboard, or `None` when it does not exist.
    fn get(
        &self,
        id: Uuid,
    ) -> impl Future<Output = Result<Option<StoredDashboard>, Self::Err>> + Send;

    /// The dashboards among `ids` that exist.
    fn list(&self, ids: &[Uuid]) -> impl Future<Output = Result<Vec<Dashboard>, Self::Err>> + Send;

    /// Replace the title and/or widgets; false when the dashboard is gone.
    fn update(
        &self,
        id: Uuid,
        name: Option<&str>,
        widgets: Option<&[Widget]>,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Grant or revoke the team's view of the dashboard.
    fn set_sharing(
        &self,
        id: Uuid,
        team_id: Uuid,
        sharing: DashboardSharing,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Delete the dashboard and its grants; false when it was already gone.
    fn delete(&self, id: Uuid) -> impl Future<Output = Result<bool, Self::Err>> + Send;
}

/// The dashboards use cases. Every method takes the receipt its access
/// check minted, at the level the use case needs.
pub trait DashboardService: Send + Sync + 'static {
    /// Create a dashboard owned by `creator`, on the creator's team.
    fn create(
        &self,
        creator: MacroUserIdStr<'static>,
        request: CreateDashboard,
    ) -> impl Future<Output = Result<RenderedDashboard, DashboardError>> + Send;

    /// Read a dashboard, running every widget's query as the viewer.
    fn get(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
    ) -> impl Future<Output = Result<RenderedDashboard, DashboardError>> + Send;

    /// Change a dashboard's title, widgets or (owner only) sharing.
    fn update(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        request: UpdateDashboard,
    ) -> impl Future<Output = Result<RenderedDashboard, DashboardError>> + Send;

    /// Delete a dashboard.
    fn delete(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
    ) -> impl Future<Output = Result<(), DashboardError>> + Send;

    /// The dashboards `user` can open on their team.
    fn list(
        &self,
        user: MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<Vec<DashboardSummary>, DashboardError>> + Send;
}
