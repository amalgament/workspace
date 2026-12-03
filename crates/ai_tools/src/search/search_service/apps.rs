//! Apps built in the workspace, in NameSearch. Like databases they are not in
//! the search index (an app is not a Soup kind), so a model asked about "the
//! loan board" would find nothing by name. NameSearch matches the query
//! against the names of the apps the person can open, the same catalog
//! ListApps and the sidebar show, and returns each hit with its id and the
//! calls that use it.

use macro_user_id::user_id::MacroUserIdStr;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use workspace_apps::domain::models::AppSummary;
use workspace_apps::domain::ports::AppService as _;

use super::databases::name_matches;
use super::types::SearchMatchType;
use crate::tool_context::ToolAppsToolContext;

#[cfg(test)]
mod test;

/// Most app results one search returns.
const APP_RESULTS: usize = 10;

/// What to do with an app result.
const NEXT_STEP: &str = "ListAppActions with this appId to see what its buttons do, then \
    RunAppAction to use it; ReadApp for its code and the databases it declares (query those \
    with QueryDatabase); link it with its mention.";

/// An app whose name matched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppSearchResult {
    /// The app's id, as ReadApp, ListAppActions and RunAppAction take it.
    pub app_id: String,
    /// Its name.
    pub name: String,
    /// The person's access to it: view, comment, edit or owner.
    pub access: String,
    /// When it last changed, as an ISO time.
    pub updated_at: String,
    /// What to call next.
    pub next: String,
}

/// The apps among `apps`, in the order given, whose name matches `query`, at
/// most [`APP_RESULTS`].
pub(super) fn matching(
    apps: Vec<AppSummary>,
    query: &str,
    match_type: SearchMatchType,
) -> Vec<AppSearchResult> {
    let terms = super::databases::words(query);
    apps.into_iter()
        .filter(|app| name_matches(&terms, &app.name, match_type))
        .take(APP_RESULTS)
        .map(|app| AppSearchResult {
            app_id: app.id.to_string(),
            name: app.name,
            access: app.access.to_string(),
            updated_at: app.updated_at.to_rfc3339(),
            next: NEXT_STEP.to_owned(),
        })
        .collect()
}

/// The person's apps matching `query`, most recently changed first. A failed
/// listing is logged and answers none: the rest of the search still stands.
pub(super) async fn search(
    context: &ToolAppsToolContext,
    user: &MacroUserIdStr<'static>,
    query: &str,
    match_type: SearchMatchType,
) -> Vec<AppSearchResult> {
    match context.service.list(user.clone()).await {
        Ok(apps) => matching(apps, query, match_type),
        Err(error) => {
            tracing::warn!(error = ?error, "name search could not list apps");
            Vec::new()
        }
    }
}
