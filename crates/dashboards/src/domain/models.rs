//! A dashboard, its widgets, and what reading one returns.

use chrono::{DateTime, Utc};
use entity_access::domain::models::{AccessError, AccessLevel};
use macro_user_id::user_id::MacroUserIdStr;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use workspace_query::{QueryError, QueryResult, QuerySpec};

/// The stored widget list's format version. Readers refuse any other.
pub const WIDGETS_VERSION: i16 = 1;
/// Most widgets one dashboard holds.
pub const MAX_WIDGETS: usize = 24;
/// Longest dashboard or widget title, in characters.
pub const MAX_TITLE_CHARS: usize = 200;

/// How a widget shows its query's answer.
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum WidgetDisplay {
    /// One big number.
    Number,
    /// A table of rows or groups.
    Table,
    /// A bar per group.
    Bar,
    /// A list of records.
    List,
}

/// One card on a dashboard: a stored query and how to show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
// The forms API already names a schema `Widget`.
#[cfg_attr(feature = "inbound", schema(as = DashboardWidget))]
#[serde(rename_all = "camelCase")]
pub struct Widget {
    /// Stable id within the dashboard.
    pub id: Uuid,
    /// The card's title.
    pub title: String,
    /// The question the card asks.
    pub query: QuerySpec,
    /// How the answer is shown.
    pub display: WidgetDisplay,
}

/// Who besides the owner can open a dashboard.
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum DashboardSharing {
    /// Only the owner.
    Private,
    /// Everyone on the owner's team can view it.
    Team,
}

/// A stored dashboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dashboard {
    /// The dashboard's id.
    pub id: Uuid,
    /// Its title.
    pub name: String,
    /// The owner.
    pub user_id: MacroUserIdStr<'static>,
    /// The team it belongs to; `None` when its owner had no team.
    pub team_id: Option<Uuid>,
    /// Its widgets, in order.
    pub widgets: Vec<Widget>,
    /// When it was created.
    pub created_at: DateTime<Utc>,
    /// When it last changed.
    pub updated_at: DateTime<Utc>,
}

/// A widget's answer for this viewer, or why it has none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum WidgetOutcome {
    /// The query ran.
    Ready {
        /// Its result.
        result: QueryResult,
    },
    /// The query could not run; the other widgets still show.
    Failed {
        /// What went wrong, safe to show.
        message: String,
    },
}

/// A widget with its answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RenderedWidget {
    /// The widget.
    pub widget: Widget,
    /// Its answer for the viewer.
    pub outcome: WidgetOutcome,
}

/// A dashboard as one viewer reads it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RenderedDashboard {
    /// The dashboard's id.
    pub id: Uuid,
    /// Its title.
    pub name: String,
    /// The owner's user id.
    pub owner_id: String,
    /// The team it belongs to.
    pub team_id: Option<Uuid>,
    /// Who besides the owner can open it.
    pub sharing: DashboardSharing,
    /// The viewer's access level.
    pub access: AccessLevel,
    /// Its widgets with their answers, in order.
    pub widgets: Vec<RenderedWidget>,
    /// When it was created.
    pub created_at: DateTime<Utc>,
    /// When it last changed.
    pub updated_at: DateTime<Utc>,
}

/// A dashboard in the viewer's catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DashboardSummary {
    /// The dashboard's id.
    pub id: Uuid,
    /// Its title.
    pub name: String,
    /// The viewer's access level.
    pub access: AccessLevel,
    /// When it last changed.
    pub updated_at: DateTime<Utc>,
}

/// A new dashboard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct CreateDashboard {
    /// Its title.
    pub name: String,
    /// Who besides the owner can open it; private when omitted.
    #[serde(default)]
    pub sharing: Option<DashboardSharing>,
}

/// Changes to a dashboard; omitted fields stay as they are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UpdateDashboard {
    /// A new title.
    #[serde(default)]
    pub name: Option<String>,
    /// The full new widget list, in order.
    #[serde(default)]
    pub widgets: Option<Vec<Widget>>,
    /// New sharing; owner only.
    #[serde(default)]
    pub sharing: Option<DashboardSharing>,
}

/// Why a dashboard request was refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum DashboardError {
    /// The dashboard does not exist.
    #[error("dashboard not found")]
    NotFound,
    /// The caller lacks the access the request needs.
    #[error("you lack the access this dashboard request needs")]
    Forbidden,
    /// The dashboard belongs to a team the viewer is not on.
    #[error("this dashboard belongs to another team")]
    OtherTeam,
    /// Team sharing needs a team.
    #[error("you are not on a team, so a dashboard cannot be shared with one")]
    NoTeam,
    /// The request is malformed.
    #[error("{0}")]
    Invalid(String),
    /// A widget's query is invalid.
    #[error("widget {widget}: {source}")]
    InvalidWidget {
        /// The widget.
        widget: Uuid,
        /// Why.
        #[source]
        source: QueryError,
    },
    /// Access could not be checked.
    #[error("access check failed")]
    Access(#[source] AccessError),
    /// Something else failed.
    #[error("internal error: {0:?}")]
    Internal(rootcause::Report),
}
