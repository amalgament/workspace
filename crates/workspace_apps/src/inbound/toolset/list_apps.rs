use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{AppsToolContext, tool_error};
use crate::domain::models::AppSummary;
use crate::domain::ports::AppService;

/// Most apps one list returns.
pub const MAX_LISTED_APPS: usize = 200;

/// List the apps the user can open.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ListApps",
    description = "List the apps the user can open, most recently changed first: id, name, \
        owner, when it last changed and the user's access to it. Use ReadApp for one app's code."
)]
pub struct ListApps {
    /// Keep only apps whose name contains this text, in any letter case.
    #[serde(default)]
    pub name_contains: Option<String>,
}

impl ToolAnnotated for ListApps {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("List apps");
}

/// One app in a list.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListedApp {
    /// The app's id, for ReadApp and EditApp.
    pub app_id: Uuid,
    /// Its name.
    pub name: String,
    /// The owner's user id.
    pub owner_id: String,
    /// When it last changed, as an ISO time.
    pub updated_at: String,
    /// The user's access: view, comment, edit or owner.
    pub access: String,
}

impl From<AppSummary> for ListedApp {
    fn from(app: AppSummary) -> Self {
        Self {
            app_id: app.id,
            name: app.name,
            owner_id: app.owner_id,
            updated_at: app.updated_at.to_rfc3339(),
            access: app.access.to_string(),
        }
    }
}

/// The apps a list call returns.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListedApps {
    /// The apps, most recently changed first.
    pub apps: Vec<ListedApp>,
    /// How many matched; more than `apps` holds when the list was cut.
    pub total: usize,
}

#[async_trait]
impl<Service, EntityAccess> AsyncTool<AppsToolContext<Service, EntityAccess>> for ListApps
where
    Service: AppService,
    EntityAccess: EntityAccessService,
{
    type Output = ListedApps;

    #[tracing::instrument(skip_all, fields(user_id = ?request.user_id), err)]
    async fn call(
        &self,
        context: ServiceContext<AppsToolContext<Service, EntityAccess>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        // The same call as `GET /apps`: the service keeps only what this
        // user can open on their team.
        let apps = context
            .service
            .list(request.user_id)
            .await
            .map_err(tool_error)?;
        let wanted = self
            .name_contains
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_lowercase);
        let matching: Vec<ListedApp> = apps
            .into_iter()
            .filter(|app| {
                wanted
                    .as_ref()
                    .is_none_or(|text| app.name.to_lowercase().contains(text))
            })
            .map(ListedApp::from)
            .collect();
        let total = matching.len();
        Ok(ListedApps {
            apps: matching.into_iter().take(MAX_LISTED_APPS).collect(),
            total,
        })
    }
}
