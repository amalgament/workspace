use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolCallError,
    ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::models::{EditAccessLevel, ViewAccessLevel};
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::Deserialize;
use uuid::Uuid;

use super::app_edits::{AppEdit, EditPart, apply_edits};
use super::{AppsToolContext, ToolApp, parse_queries, saved, tool_error, without_cdata};
use crate::domain::models::{AppError, AppManifest, AppSharing, AppSource, CellShape, UpdateApp};
use crate::domain::ports::AppService;

/// Change an app, saved as a new version the person can roll back.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "EditApp",
    description = "Change an existing app, such as \"make the button green\" or \"add a \
        filter by owner\". Call ReadApp first, change what was asked and keep everything else. \
        Prefer `edits`, the way code edits work: each replaces one exact block of the html, css, \
        js or manifest (oldText copied from ReadApp, appearing exactly once; newText its \
        replacement), so you send only what changes and never retype the rest. If any edit \
        does not match, nothing is saved and the error says which: ReadApp again and fix that \
        edit. HTML, CSS and JS can instead be sent whole, which replaces that part (only for a \
        small app or a full rewrite); queries and the manifest are replaced whole when sent, \
        and every part left out is kept. When the change reads or writes something new, add \
        it to the manifest (an edit, or the full new manifest). A change that fails validation \
        saves nothing. Every save keeps the version before it as `restorePoint` in the history, \
        which the person can bring back in one click and you with RestoreApp, so never refuse \
        a change for fear of losing the old one. After saving, always run TestApp on the app; \
        if it fails, fix the change with another edit, or bring back `restorePoint` with \
        RestoreApp. If the app changed since baseVersion, nothing is saved: \
        ReadApp again and redo the change. Link the app in your reply with the returned \
        `mention`. The app contract (the `workspace` bridge, the manifest, cells, actions \
        and the kit) is CreateApp's description: follow it for every change."
)]
pub struct EditApp {
    /// The app's id.
    pub app_id: Uuid,
    /// The version ReadApp returned.
    pub base_version: i32,
    /// What this change does, in a few plain words, shown in the version history.
    pub note: String,
    /// A new name.
    #[serde(default)]
    pub name: Option<String>,
    /// Exact-block replacements, applied in order to the base version: the
    /// preferred way to change an app. A part changed here is not also sent
    /// whole.
    #[serde(default)]
    pub edits: Vec<AppEdit>,
    /// The full new body markup.
    #[serde(default)]
    pub html: Option<String>,
    /// The full new stylesheet.
    #[serde(default)]
    pub css: Option<String>,
    /// The full new script.
    #[serde(default)]
    pub js: Option<String>,
    /// The full new list of named queries.
    #[serde(default)]
    pub queries: Option<Vec<serde_json::Value>>,
    /// The full new manifest of what the app reads and writes.
    #[serde(default)]
    pub manifest: Option<AppManifest>,
    /// New sharing, only when the person asks: "private" (only me), "team"
    /// (the team can use it) or "team_edit" (the team can use and edit it).
    /// Only the app's owner can change it. Sharing with the team also gives
    /// the team the access the app needs to each database its manifest
    /// declares; tell the person what `sharedDataNote` says.
    #[serde(default)]
    pub sharing: Option<AppSharing>,
}

impl ToolAnnotated for EditApp {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::destructive("Edit app");
}

#[async_trait]
impl<Service, EntityAccess> AsyncTool<AppsToolContext<Service, EntityAccess>> for EditApp
where
    Service: AppService,
    EntityAccess: EntityAccessService,
{
    type Output = ToolApp;

    #[tracing::instrument(skip_all, fields(user_id = ?request.user_id, app_id = %self.app_id), err)]
    async fn call(
        &self,
        context: ServiceContext<AppsToolContext<Service, EntityAccess>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let queries = self.queries.as_deref().map(parse_queries).transpose()?;
        let receipt = context
            .receipt::<EditAccessLevel>(&request.user_id, self.app_id, "edit")
            .await?;
        let mut unwrapped = Vec::new();
        let html = self
            .html
            .as_deref()
            .map(|code| without_cdata("html", code, &mut unwrapped));
        let css = self
            .css
            .as_deref()
            .map(|code| without_cdata("css", code, &mut unwrapped));
        let js = self
            .js
            .as_deref()
            .map(|code| without_cdata("js", code, &mut unwrapped));
        // Only whole new js is written against the labeled reference; an
        // edit to the script keeps the cell shape it was written for.
        let js_sent = js.is_some();
        sent_once(
            &self.edits,
            html.is_some(),
            css.is_some(),
            js.is_some(),
            self.manifest.is_some(),
        )?;
        // A part left out keeps its current text, and the cell shape follows
        // the current manifest, so read the base version.
        let (source, current_manifest, edited_manifest_sent) = if html.is_some()
            || css.is_some()
            || js.is_some()
            || self.manifest.is_some()
            || !self.edits.is_empty()
        {
            let view = context
                .receipt::<ViewAccessLevel>(&request.user_id, self.app_id, "read")
                .await?;
            let current = context.service.get(view).await.map_err(tool_error)?;
            if !self.edits.is_empty() && current.version != self.base_version {
                return Err(tool_error(AppError::Stale {
                    base: self.base_version,
                    current: current.version,
                }));
            }
            let edited =
                apply_edits(&self.edits, &current.source, &current.manifest).map_err(|error| {
                    ToolCallError {
                        description: error.to_string(),
                        internal_error: anyhow::Error::new(error),
                    }
                })?;
            let html = html.or(edited.html);
            let css = css.or(edited.css);
            let js = js.or(edited.js);
            let source = (html.is_some() || css.is_some() || js.is_some()).then(|| AppSource {
                html: html.unwrap_or(current.source.html),
                css: css.unwrap_or(current.source.css),
                js: js.unwrap_or(current.source.js),
            });
            (source, Some(current.manifest), edited.manifest)
        } else {
            (None, None, None)
        };
        let manifest = edited_manifest(
            self.manifest.clone().or(edited_manifest_sent),
            current_manifest,
            js_sent,
        );
        let app = context
            .service
            .update(
                receipt,
                UpdateApp {
                    name: self.name.clone(),
                    source,
                    queries,
                    manifest,
                    note: Some(self.note.clone()),
                    sharing: self.sharing,
                    base_version: Some(self.base_version),
                },
            )
            .await
            .map_err(tool_error)?;
        // The version this edit replaced stays in the history; a new
        // version was saved only when the app moved past the base.
        let restore_point = (app.version > self.base_version).then_some(self.base_version);
        let mut tool_app = saved(context.service.as_ref(), &request.user_id, app, &unwrapped).await;
        tool_app.restore_point = restore_point;
        Ok(tool_app)
    }
}

/// Refuse a part that is both sent whole and edited, since which one wins
/// would be a guess.
fn sent_once(
    edits: &[AppEdit],
    html: bool,
    css: bool,
    js: bool,
    manifest: bool,
) -> Result<(), ToolCallError> {
    let clash = edits.iter().find(|edit| match edit.part {
        EditPart::Html => html,
        EditPart::Css => css,
        EditPart::Js => js,
        EditPart::Manifest => manifest,
    });
    match clash {
        Some(edit) => Err(ToolCallError {
            description: format!(
                "{} was sent whole and in edits; send it one way. Nothing was saved.",
                edit.part.name()
            ),
            internal_error: anyhow::anyhow!("an app part was sent whole and edited"),
        }),
        None => Ok(()),
    }
}

/// The manifest an edit saves. A manifest sent without `cells` takes the
/// labeled shape when the edit sends new js (written against this
/// reference), else keeps the current version's shape; `cells` sent
/// explicitly always wins. An edit that sends no manifest saves none, so the
/// stored one, its cell shape included, stays exactly as it was.
pub(crate) fn edited_manifest(
    sent: Option<AppManifest>,
    current: Option<AppManifest>,
    js_sent: bool,
) -> Option<AppManifest> {
    let current_cells = current.as_ref().and_then(|current| current.cells);
    match sent {
        Some(mut manifest) => {
            if manifest.cells.is_none() {
                manifest.cells = if js_sent {
                    Some(CellShape::Labeled)
                } else {
                    current_cells
                };
            }
            Some(manifest)
        }
        // No manifest sent: the stored one stays exactly as it is, cells
        // included, so new js written for raw cells keeps reading raw.
        None => None,
    }
}
