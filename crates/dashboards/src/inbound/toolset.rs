//! Agent tools that build and read dashboards through the same service and
//! receipts as the HTTP routes, so a tool reaches exactly what the API can.

#[cfg(test)]
mod test;

use std::sync::Arc;

use ai_toolset::{
    AsyncTool, AsyncToolCollection, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations,
    ToolCallError, ToolResult,
};
use async_trait::async_trait;
use bot_id::BotId;
use entity_access::domain::models::{
    AccessError, BotAccessScope, EditAccessLevel, EntityAccessReceipt, EntityType,
    OwnerAccessLevel, RequiredPermission, ViewAccessLevel,
};
use entity_access::domain::ports::EntityAccessService;
use macro_user_id::user_id::MacroUserIdStr;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use workspace_query::domain::models::{RECORDS_PER_GROUP, RECORDS_PER_RESULT};
use workspace_query::{GroupCount, ListedRecord, QueryResult, QuerySpec, QueryValue, RecordRef};

use crate::domain::models::{
    CreateDashboard as CreateRequest, DashboardError, DashboardSharing, RenderedDashboard,
    UpdateDashboard as UpdateRequest, Widget, WidgetDisplay, WidgetOutcome,
};
use crate::domain::ports::DashboardService;

/// What the dashboard tools run on, and the agent they act as.
pub struct DashboardToolContext<Service, Access> {
    /// The dashboards service.
    pub service: Arc<Service>,
    /// Mints the receipts reads and edits are gated on.
    pub entity_access: Arc<Access>,
    /// The agent acting for the requesting user.
    pub actor: BotId,
}

impl<Service, Access> Clone for DashboardToolContext<Service, Access> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            entity_access: self.entity_access.clone(),
            actor: self.actor,
        }
    }
}

impl<Service: DashboardService, Access: EntityAccessService> DashboardToolContext<Service, Access> {
    /// The tools over `service`, acting as the Macro AI bot.
    pub fn new(service: Arc<Service>, entity_access: Arc<Access>) -> Self {
        Self {
            service,
            entity_access,
            actor: bot_id::MACRO_AI_BOT_ID,
        }
    }

    async fn receipt<Level: RequiredPermission>(
        &self,
        user: &MacroUserIdStr<'static>,
        dashboard_id: Uuid,
    ) -> Result<EntityAccessReceipt<Level>, ToolCallError> {
        self.entity_access
            .generate_bot_entity_access_receipt::<Level>(
                self.actor,
                BotAccessScope::user(user.clone()),
                &dashboard_id.to_string(),
                EntityType::Dashboard,
            )
            .await
            .map_err(|error| {
                let description = match &error {
                    AccessError::NotFound(_) => format!(
                        "No dashboard with id {dashboard_id} exists. Call ListDashboards for the user's dashboards."
                    ),
                    AccessError::Unauthorized | AccessError::UnauthorizedWithMessage(_) => {
                        format!("The user cannot do that to dashboard {dashboard_id}.")
                    }
                    _ => format!("Access to dashboard {dashboard_id} could not be checked."),
                };
                ToolCallError {
                    description,
                    internal_error: error.into(),
                }
            })
    }

    /// Whether `user` is on a team, and so can share a dashboard with one.
    pub async fn on_team(&self, user: &MacroUserIdStr<'static>) -> ToolResult<bool> {
        self.entity_access
            .get_user_team(user)
            .await
            .map(|team| team.is_some())
            .map_err(|error| ToolCallError {
                description: "The user's team could not be read.".to_owned(),
                internal_error: error.into(),
            })
    }

    /// Create a dashboard owned by `user` with `widgets`, as one step the
    /// caller sees: a dashboard whose widgets are refused is removed again,
    /// so a failed create leaves nothing behind.
    pub async fn create(
        &self,
        user: &MacroUserIdStr<'static>,
        name: String,
        sharing: Option<DashboardSharing>,
        widgets: Vec<WidgetInput>,
    ) -> ToolResult<ToolDashboard> {
        let widgets = with_ids(widgets);
        // Refuse a bad widget before anything is stored.
        for widget in &widgets {
            widget.query.validate().map_err(|source| {
                dashboard_error(DashboardError::InvalidWidget {
                    widget: widget.id,
                    source,
                })
            })?;
        }
        let created = self
            .service
            .create(user.clone(), CreateRequest { name, sharing })
            .await
            .map_err(dashboard_error)?;
        if widgets.is_empty() {
            return Ok(created.into());
        }
        let receipt = self.receipt::<EditAccessLevel>(user, created.id).await?;
        match self
            .service
            .update(
                receipt,
                UpdateRequest {
                    widgets: Some(widgets),
                    ..UpdateRequest::default()
                },
            )
            .await
        {
            Ok(rendered) => Ok(rendered.into()),
            Err(error) => {
                if let Ok(owner) = self
                    .entity_access
                    .generate_bot_entity_access_receipt(
                        self.actor,
                        BotAccessScope::user(user.clone()),
                        &created.id.to_string(),
                        EntityType::Dashboard,
                    )
                    .await
                    && let Err(cleanup) = self.service.delete(owner).await
                {
                    tracing::warn!(error = ?cleanup, dashboard_id = %created.id, "could not remove a dashboard whose widgets were refused");
                }
                Err(dashboard_error(error))
            }
        }
    }
}

fn dashboard_error(error: DashboardError) -> ToolCallError {
    let description = match &error {
        DashboardError::Internal(_) | DashboardError::Access(_) => {
            "The dashboards service failed.".to_owned()
        }
        other => other.to_string(),
    };
    ToolCallError {
        description,
        internal_error: anyhow::Error::new(error),
    }
}

/// CreateDashboard, UpdateDashboard, ReadDashboard, ListDashboards and
/// DeleteDashboard.
pub fn dashboard_toolset<Service: DashboardService, Access: EntityAccessService>()
-> AsyncToolCollection<DashboardToolContext<Service, Access>> {
    AsyncToolCollection::new()
        .add_tool::<CreateDashboard, DashboardToolContext<Service, Access>>()
        .add_tool::<UpdateDashboard, DashboardToolContext<Service, Access>>()
        .add_tool::<ReadDashboard, DashboardToolContext<Service, Access>>()
        .add_tool::<ListDashboards, DashboardToolContext<Service, Access>>()
        .add_tool::<DeleteDashboard, DashboardToolContext<Service, Access>>()
}

/// One widget as the model writes it.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WidgetInput {
    /// The widget's id, to keep an existing widget; omit for a new one.
    #[serde(default)]
    pub id: Option<Uuid>,
    /// The card's title.
    pub title: String,
    /// How the answer is shown: `number` for a count or sum, `bar` or
    /// `table` for a group count, `list` for a list.
    pub display: WidgetDisplay,
    /// The question. Database rows: source `{"kind":"database_rows","tableId":...}`;
    /// filter, group and sum by a column's `propertyId` from DescribeDatabase,
    /// and match select options by their `id`.
    pub query: QuerySpec,
}

fn with_ids(widgets: Vec<WidgetInput>) -> Vec<Widget> {
    widgets
        .into_iter()
        .map(|widget| Widget {
            id: widget.id.unwrap_or_else(Uuid::now_v7),
            title: widget.title,
            query: widget.query,
            display: widget.display,
        })
        .collect()
}

/// Most record references a widget's answer shows the model by default.
pub const TOOL_RECORDS_PER_RESULT: usize = 5;
/// Most record references a group shows the model by default.
pub const TOOL_RECORDS_PER_GROUP: usize = 3;

/// How many record references a tool answer carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordDetail {
    /// A few per answer and per group: enough to link, small enough that a
    /// dashboard fits a small model's context.
    Sample,
    /// Every reference the query kept (50 per answer, 20 per group).
    Full,
}

impl RecordDetail {
    fn caps(self) -> (usize, usize) {
        match self {
            Self::Sample => (TOOL_RECORDS_PER_RESULT, TOOL_RECORDS_PER_GROUP),
            Self::Full => (RECORDS_PER_RESULT, RECORDS_PER_GROUP),
        }
    }
}

/// A widget with its answer, as the model reads it.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolWidget {
    /// The widget's id.
    pub id: Uuid,
    /// Its title.
    pub title: String,
    /// How it is shown.
    pub display: WidgetDisplay,
    /// Its question.
    pub query: QuerySpec,
    /// Its answer for the requesting user: the computed value, when it was
    /// computed, and some of the records behind it, or why it could not run.
    /// Quote numbers from here; never compute them yourself, and never count
    /// the listed records.
    #[schemars(with = "serde_json::Value")]
    pub outcome: ToolOutcome,
}

/// A widget's answer as the model reads it.
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ToolOutcome {
    /// The query ran.
    Ready {
        /// Its result.
        result: ToolAnswer,
    },
    /// The query could not run; the other widgets still show.
    Failed {
        /// What went wrong.
        message: String,
    },
}

/// A query result with its record lists cut to a [`RecordDetail`]. Every
/// number is kept; `dependencies` is left out because it repeats the query.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnswer {
    /// The answer.
    pub value: ToolValue,
    /// When the records were read.
    pub as_of: chrono::DateTime<chrono::Utc>,
    /// Some of the records behind the answer.
    pub records: Vec<RecordRef>,
    /// How many contributing records are not in `records`.
    #[serde(skip_serializing_if = "is_zero")]
    pub more_records: u64,
    /// How many records contributed.
    pub total_records: u64,
    /// False when more records matched than one run reads.
    pub complete: bool,
}

/// The computed answer as the model reads it.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolValue {
    /// A count or a sum.
    Number {
        /// The number.
        value: f64,
    },
    /// Counts per value, largest first.
    Groups {
        /// The groups.
        groups: Vec<ToolGroup>,
    },
    /// The listed rows, in order. A list widget's rows are its answer, so
    /// they are never cut.
    Rows {
        /// The rows.
        rows: Vec<ListedRecord>,
    },
}

/// One group of a group count as the model reads it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolGroup {
    /// The value: an option id, an entity id, or text; null for no value.
    pub key: Option<String>,
    /// How many records hold it.
    pub count: u64,
    /// Some of the records holding it.
    pub records: Vec<RecordRef>,
    /// How many records holding it are not in `records`.
    #[serde(skip_serializing_if = "is_zero")]
    pub more_records: u64,
}

fn is_zero(count: &u64) -> bool {
    *count == 0
}

/// Keep the first `cap` of `records`, and say how many of `total` are left
/// out.
fn cut(mut records: Vec<RecordRef>, cap: usize, total: u64) -> (Vec<RecordRef>, u64) {
    records.truncate(cap);
    let kept = u64::try_from(records.len()).unwrap_or(u64::MAX);
    (records, total.saturating_sub(kept))
}

impl ToolAnswer {
    fn new(result: QueryResult, detail: RecordDetail) -> Self {
        let (per_result, per_group) = detail.caps();
        let value = match result.value {
            QueryValue::Number { value } => ToolValue::Number { value },
            QueryValue::Rows { rows } => ToolValue::Rows { rows },
            QueryValue::Groups { groups } => ToolValue::Groups {
                groups: groups
                    .into_iter()
                    .map(|GroupCount { key, count, records }| {
                        let (records, more_records) = cut(records, per_group, count);
                        ToolGroup {
                            key,
                            count,
                            records,
                            more_records,
                        }
                    })
                    .collect(),
            },
        };
        let (records, more_records) = cut(result.records, per_result, result.total_records);
        Self {
            value,
            as_of: result.as_of,
            records,
            more_records,
            total_records: result.total_records,
            complete: result.complete,
        }
    }
}

impl ToolOutcome {
    fn new(outcome: WidgetOutcome, detail: RecordDetail) -> Self {
        match outcome {
            WidgetOutcome::Ready { result } => Self::Ready {
                result: ToolAnswer::new(result, detail),
            },
            WidgetOutcome::Failed { message } => Self::Failed { message },
        }
    }
}

/// A dashboard as the model reads it.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolDashboard {
    /// The dashboard's id.
    pub id: Uuid,
    /// Its title.
    pub name: String,
    /// Who besides the owner can open it.
    pub sharing: DashboardSharing,
    /// Its widgets with their answers, in order.
    pub widgets: Vec<ToolWidget>,
    /// How to mention it in a reply.
    pub mention: String,
}

impl ToolDashboard {
    /// `dashboard` with each widget's record lists cut to `detail`.
    pub fn new(dashboard: RenderedDashboard, detail: RecordDetail) -> Self {
        Self {
            mention: mention(dashboard.id, &dashboard.name),
            id: dashboard.id,
            name: dashboard.name,
            sharing: dashboard.sharing,
            widgets: dashboard
                .widgets
                .into_iter()
                .map(|rendered| ToolWidget {
                    id: rendered.widget.id,
                    title: rendered.widget.title,
                    display: rendered.widget.display,
                    query: rendered.widget.query,
                    outcome: ToolOutcome::new(rendered.outcome, detail),
                })
                .collect(),
        }
    }
}

impl From<RenderedDashboard> for ToolDashboard {
    fn from(dashboard: RenderedDashboard) -> Self {
        Self::new(dashboard, RecordDetail::Sample)
    }
}

/// The mention that links a dashboard in an in-app reply.
pub fn mention(id: Uuid, name: &str) -> String {
    format!(
        "<m-document-mention>{}</m-document-mention>",
        serde_json::json!({"documentId": id, "documentName": name, "blockName": "dashboard"})
    )
}

/// Make a dashboard.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "CreateDashboard",
    description = "Create a dashboard: a titled list of widgets, each a stored query over workspace records (tasks, documents, projects, or the rows of one database table) shown as a number, table, bar chart or list. A dashboard stores questions, never answers: every view runs each query as the viewer, so numbers stay current and a viewer sees only what they may open. For database rows, call DescribeDatabase first and use the table's `id`, each column's `propertyId`, and option `id`s; never invent ids. Each call creates a new dashboard. Returns the dashboard with each widget's first answer and a few of the records behind it (`moreRecords` says how many more); quote numbers from those answers, never your own or a count of listed records. Mention it in replies with the returned `mention`."
)]
pub struct CreateDashboard {
    /// The dashboard's title.
    pub name: String,
    /// `team` lets the user's team view it; private when omitted.
    #[serde(default)]
    pub sharing: Option<DashboardSharing>,
    /// Its widgets, in order (at most 24).
    #[serde(default)]
    pub widgets: Vec<WidgetInput>,
}

impl ToolAnnotated for CreateDashboard {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::additive("Create dashboard");
}

#[async_trait]
impl<Service: DashboardService, Access: EntityAccessService>
    AsyncTool<DashboardToolContext<Service, Access>> for CreateDashboard
{
    type Output = ToolDashboard;

    async fn call(
        &self,
        context: ServiceContext<DashboardToolContext<Service, Access>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        context
            .create(
                &request.user_id,
                self.name.clone(),
                self.sharing,
                self.widgets.clone(),
            )
            .await
    }
}

/// Change a dashboard.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "UpdateDashboard",
    description = "Rename a dashboard, change who can view it (owner only), or replace its widgets. `widgets` is the complete new list in order: ReadDashboard first, keep each widget you are not changing with its `id`, and leave out the ones to remove. Same query rules as CreateDashboard. Returns the dashboard with each widget's answer and a few of its records, as CreateDashboard does."
)]
pub struct UpdateDashboard {
    /// The dashboard, from ListDashboards or CreateDashboard.
    pub dashboard_id: Uuid,
    /// A new title.
    #[serde(default)]
    pub name: Option<String>,
    /// New sharing; only the owner can change it.
    #[serde(default)]
    pub sharing: Option<DashboardSharing>,
    /// The complete new widget list, in order.
    #[serde(default)]
    pub widgets: Option<Vec<WidgetInput>>,
}

impl ToolAnnotated for UpdateDashboard {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::destructive("Update dashboard").with_idempotent();
}

#[async_trait]
impl<Service: DashboardService, Access: EntityAccessService>
    AsyncTool<DashboardToolContext<Service, Access>> for UpdateDashboard
{
    type Output = ToolDashboard;

    async fn call(
        &self,
        context: ServiceContext<DashboardToolContext<Service, Access>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt = context
            .receipt::<EditAccessLevel>(&request.user_id, self.dashboard_id)
            .await?;
        context
            .service
            .update(
                receipt,
                UpdateRequest {
                    name: self.name.clone(),
                    widgets: self.widgets.clone().map(with_ids),
                    sharing: self.sharing,
                },
            )
            .await
            .map(ToolDashboard::from)
            .map_err(dashboard_error)
    }
}

/// Read a dashboard's widgets and current answers.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ReadDashboard",
    description = "Read a dashboard: its widgets, their queries, and each one's current answer as the user sees it, with the time it was computed and a few of the records behind it (`moreRecords` says how many are not listed). Quote these numbers; never compute them yourself or count the listed records. To list the records behind one widget, pass its `widgetId` with `allRecords: true`: up to 50 per answer and 20 per group."
)]
pub struct ReadDashboard {
    /// The dashboard.
    pub dashboard_id: Uuid,
    /// Return only this widget.
    #[serde(default)]
    pub widget_id: Option<Uuid>,
    /// With `widgetId`: list every record the answer kept, not a few.
    #[serde(default)]
    pub all_records: bool,
}

impl ToolAnnotated for ReadDashboard {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Read dashboard");
}

#[async_trait]
impl<Service: DashboardService, Access: EntityAccessService>
    AsyncTool<DashboardToolContext<Service, Access>> for ReadDashboard
{
    type Output = ToolDashboard;

    async fn call(
        &self,
        context: ServiceContext<DashboardToolContext<Service, Access>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        if self.all_records && self.widget_id.is_none() {
            return Err(ToolCallError {
                description: "`allRecords` lists one widget's records: pass that widget's `widgetId` too. Call ReadDashboard without them for the widget ids.".to_owned(),
                internal_error: anyhow::anyhow!("allRecords without widgetId"),
            });
        }
        let receipt = context
            .receipt::<ViewAccessLevel>(&request.user_id, self.dashboard_id)
            .await?;
        let mut rendered = context
            .service
            .get(receipt)
            .await
            .map_err(dashboard_error)?;
        if let Some(widget_id) = self.widget_id {
            let known: Vec<String> = rendered
                .widgets
                .iter()
                .map(|widget| widget.widget.id.to_string())
                .collect();
            rendered.widgets.retain(|widget| widget.widget.id == widget_id);
            if rendered.widgets.is_empty() {
                return Err(ToolCallError {
                    description: format!(
                        "Dashboard {} has no widget {widget_id}. Its widgets: {}.",
                        self.dashboard_id,
                        known.join(", ")
                    ),
                    internal_error: anyhow::anyhow!("unknown widget"),
                });
            }
        }
        let detail = if self.all_records {
            RecordDetail::Full
        } else {
            RecordDetail::Sample
        };
        Ok(ToolDashboard::new(rendered, detail))
    }
}

/// List the dashboards the user can open.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[schemars(
    title = "ListDashboards",
    description = "List the dashboards the user can open, most recently changed first, with their ids."
)]
pub struct ListDashboards {}

impl ToolAnnotated for ListDashboards {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("List dashboards");
}

/// One dashboard in the user's list.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListedDashboard {
    /// The dashboard's id.
    pub id: Uuid,
    /// Its title.
    pub name: String,
    /// How to mention it in a reply.
    pub mention: String,
}

/// The user's dashboards.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ListDashboardsResponse {
    /// Most recently changed first.
    pub dashboards: Vec<ListedDashboard>,
}

#[async_trait]
impl<Service: DashboardService, Access: EntityAccessService>
    AsyncTool<DashboardToolContext<Service, Access>> for ListDashboards
{
    type Output = ListDashboardsResponse;

    async fn call(
        &self,
        context: ServiceContext<DashboardToolContext<Service, Access>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let dashboards = context
            .service
            .list(request.user_id.clone())
            .await
            .map_err(dashboard_error)?;
        Ok(ListDashboardsResponse {
            dashboards: dashboards
                .into_iter()
                .map(|dashboard| ListedDashboard {
                    mention: mention(dashboard.id, &dashboard.name),
                    id: dashboard.id,
                    name: dashboard.name,
                })
                .collect(),
        })
    }
}

/// Delete a dashboard, as the Delete action in the app does.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "DeleteDashboard",
    description = "Delete a dashboard for good, as the Delete action in the app does. Only the dashboard's owner can delete it; the records its widgets count are untouched. Use only when the user explicitly asks to delete a dashboard. MoveToTrash does not take dashboards."
)]
pub struct DeleteDashboard {
    /// The dashboard.
    pub dashboard_id: Uuid,
}

impl ToolAnnotated for DeleteDashboard {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::destructive("Delete dashboard");
}

/// The outcome of [`DeleteDashboard`].
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeleteDashboardResponse {
    /// The deleted dashboard's id.
    pub dashboard_id: Uuid,
    /// A human-readable result.
    pub message: String,
}

#[async_trait]
impl<Service: DashboardService, Access: EntityAccessService>
    AsyncTool<DashboardToolContext<Service, Access>> for DeleteDashboard
{
    type Output = DeleteDashboardResponse;

    async fn call(
        &self,
        context: ServiceContext<DashboardToolContext<Service, Access>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        // The owner receipt the HTTP delete route requires.
        let receipt = context
            .receipt::<OwnerAccessLevel>(&request.user_id, self.dashboard_id)
            .await?;
        context
            .service
            .delete(receipt)
            .await
            .map_err(dashboard_error)?;
        Ok(DeleteDashboardResponse {
            dashboard_id: self.dashboard_id,
            message: "Deleted the dashboard.".to_owned(),
        })
    }
}
