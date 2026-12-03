use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::Deserialize;

use super::{
    AppsToolContext, SDK_REFERENCE, ToolApp, parse_queries, saved, tool_error, without_cdata,
};
use crate::domain::models::{
    AppManifest, AppSharing, AppSource, CellShape, CreateApp as CreateRequest,
};
use crate::domain::ports::AppService;

/// Create an app from a description.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "CreateApp",
    description = format!("Create a new app (a custom screen in the person's workspace). Before \
        writing it, read the data it works on: ListDatabases and DescribeDatabase for tables, \
        columns, column ids and option ids. Each call creates a new app; after a timeout, read \
        the app with ReadApp instead of creating it again. Returns the saved app with its id, \
        version and `mention`. The app does not open on its own: put the returned `mention` in \
        your reply so the person can open it, and never say it is already open. {SDK_REFERENCE}")
)]
pub struct CreateApp {
    /// A short name, such as "Client intake".
    pub name: String,
    /// Markup for inside `<body>`.
    pub html: String,
    /// The stylesheet.
    #[serde(default)]
    pub css: String,
    /// The script, using the global `workspace`.
    #[serde(default)]
    pub js: String,
    /// Named workspace queries the script may run with `workspace.runQuery(name)`.
    #[serde(default)]
    pub queries: Vec<serde_json::Value>,
    /// Exactly what the script and queries read and write.
    pub manifest: AppManifest,
    /// Who besides the creator can use it: "private" (only me, the default),
    /// "team" (the team can use it) or "team_edit" (the team can use and edit it).
    /// When the person builds it for their team and has not said, ask once
    /// before creating it: "Should your team be able to edit this, or only
    /// use it?", then pass "team_edit" or "team".
    /// Sharing with the team also gives the team the access the app needs to
    /// each database its manifest declares; tell the person what
    /// `sharedDataNote` says.
    #[serde(default)]
    pub sharing: Option<AppSharing>,
}

impl ToolAnnotated for CreateApp {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::additive("Create app");
}

#[async_trait]
impl<Service, EntityAccess> AsyncTool<AppsToolContext<Service, EntityAccess>> for CreateApp
where
    Service: AppService,
    EntityAccess: EntityAccessService,
{
    type Output = ToolApp;

    #[tracing::instrument(skip_all, fields(user_id = ?request.user_id), err)]
    async fn call(
        &self,
        context: ServiceContext<AppsToolContext<Service, EntityAccess>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let queries = parse_queries(&self.queries)?;
        let mut unwrapped = Vec::new();
        let source = AppSource {
            html: without_cdata("html", &self.html, &mut unwrapped),
            css: without_cdata("css", &self.css, &mut unwrapped),
            js: without_cdata("js", &self.js, &mut unwrapped),
        };
        let app = context
            .service
            .create(
                request.user_id.clone(),
                CreateRequest {
                    name: self.name.clone(),
                    source,
                    queries,
                    // New code is written against this reference: labeled
                    // cells, unless the model asked for raw ones.
                    manifest: AppManifest {
                        cells: self.manifest.cells.or(Some(CellShape::Labeled)),
                        ..self.manifest.clone()
                    },
                    sharing: self.sharing,
                    note: Some("Created by AI".to_owned()),
                },
            )
            .await
            .map_err(tool_error)?;
        Ok(saved(context.service.as_ref(), &request.user_id, app, &unwrapped).await)
    }
}
