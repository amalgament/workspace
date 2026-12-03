//! HTTP surface for the import pipeline.

use crate::domain::models::mapped::MappedImportReport;
use crate::domain::models::{
    ImportSource, ImportState, NotionImportReport, NotionSharing, OneClickRun,
};
use crate::domain::ports::ImportError;
use crate::domain::service::{
    ImportService, ImportStager, MappedImporter, NotionPageImporter, NotionWorkspaceImporter,
    RunImportOutcome, WorkspaceImporter,
};
use axum::{
    Json, Router,
    extract::{FromRef, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use macro_authorization::{
    MacroAuthorizationExtractor, MacroAuthorizationService, MacroAuthorizationState, UserOnly,
    UserOrInternal,
};
use serde::Deserialize;
use std::str::FromStr;
use std::sync::Arc;
use utoipa::ToSchema;
use uuid::Uuid;

pub mod ledger;
#[cfg(test)]
mod test;

/// Body for accepting/declining staged imports.
#[derive(Debug, Deserialize, ToSchema)]
pub struct RunImportRequest {
    /// Staged rows to import.
    #[serde(default)]
    pub import_ids: Vec<Uuid>,
    /// Staged rows to discard.
    #[serde(default)]
    pub discard_ids: Vec<Uuid>,
}

/// Router state: the import service plus the authorization state the
/// request extractors authenticate against (auth happens in the extractor,
/// not in host-layered middleware).
pub struct ImportRouterState<T, Auth> {
    /// The import service implementation.
    pub service: Arc<T>,
    /// The authorization state used by the request extractors.
    pub authorization_state: MacroAuthorizationState<Auth>,
}

// Manual Clone impl so T doesn't need to be Clone (it's behind Arc).
impl<T, Auth> Clone for ImportRouterState<T, Auth> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            authorization_state: self.authorization_state.clone(),
        }
    }
}

impl<T, Auth> FromRef<ImportRouterState<T, Auth>> for Arc<T> {
    fn from_ref(state: &ImportRouterState<T, Auth>) -> Self {
        state.service.clone()
    }
}

impl<T, Auth> FromRef<ImportRouterState<T, Auth>> for MacroAuthorizationState<Auth> {
    fn from_ref(state: &ImportRouterState<T, Auth>) -> Self {
        state.authorization_state.clone()
    }
}

/// Build the import router.
pub fn import_router<T, Auth, S>(state: ImportRouterState<T, Auth>) -> Router<S>
where
    T: ImportService + WorkspaceImporter + MappedImporter + ImportStager + NotionPageImporter,
    Auth: MacroAuthorizationService,
    S: Send + Sync + Clone + 'static,
{
    Router::new()
        .route("/import/state", get(get_state_handler::<T, Auth>))
        .route(
            "/import/entities",
            get(ledger::list_entities_handler::<T, Auth>)
                .post(ledger::track_entity_handler::<T, Auth>),
        )
        .route(
            "/import/entities/{id}",
            delete(ledger::decline_entity_handler::<T, Auth>),
        )
        .route(
            "/import/notion/pages",
            post(ledger::import_notion_page_handler::<T, Auth>),
        )
        .route("/import/run", post(run_import_handler::<T, Auth>))
        .route(
            "/import/runs/{source}/discover",
            post(discover_handler::<T, Auth>),
        )
        .route(
            "/import/workspaces/{source}",
            get(workspace_report_handler::<T, Auth>),
        )
        .route(
            "/import/workspaces/{source}/cancel",
            post(cancel_workspace_handler::<T, Auth>),
        )
        .route(
            "/import/workspaces/{source}/approve",
            post(approve_workspace_handler::<T, Auth>),
        )
        .route("/import/everything", get(one_click_runs_handler::<T, Auth>))
        .route(
            "/import/everything/{source}",
            get(workspace_report_handler::<T, Auth>).post(import_everything_handler::<T, Auth>),
        )
        .route("/import/mapped/{id}", get(mapped_report_handler::<T, Auth>))
        .route(
            "/import/mapped/{id}/cancel",
            post(cancel_mapped_handler::<T, Auth>),
        )
        .route(
            "/import/mapped/{id}/retry-unconfirmed",
            post(retry_unconfirmed_handler::<T, Auth>),
        )
        .route("/import/notion", get(notion_report_handler::<T, Auth>))
        .route(
            "/import/notion/cancel",
            post(cancel_notion_handler::<T, Auth>),
        )
        .with_state(state)
}

/// Where the user's Notion workspace import stands.
#[utoipa::path(
    get,
    path = "/import/notion",
    responses(
        (status = 200, body = NotionImportReport),
        (status = 500, description = "Internal server error"),
    ),
    tag = "import"
)]
#[tracing::instrument(skip(service, user), fields(user_id = %user.authorization.user.macro_user_id))]
pub async fn notion_report_handler<T: NotionWorkspaceImporter, Auth: MacroAuthorizationService>(
    State(service): State<Arc<T>>,
    user: MacroAuthorizationExtractor<Auth, UserOrInternal>,
) -> Response {
    match service
        .notion_import_report(&user.authorization.user.macro_user_id)
        .await
    {
        Ok(report) => Json(report).into_response(),
        Err(e) => error_response(e),
    }
}

/// Stop planning or writing the user's Notion import. Objects already
/// imported stay.
#[utoipa::path(
    post,
    path = "/import/notion/cancel",
    responses(
        (status = 200, body = NotionImportReport, description = "Where the import stands after cancelling"),
        (status = 500, description = "Internal server error"),
    ),
    tag = "import"
)]
#[tracing::instrument(skip(service, user), fields(user_id = %user.authorization.user.macro_user_id))]
pub async fn cancel_notion_handler<T: NotionWorkspaceImporter, Auth: MacroAuthorizationService>(
    State(service): State<Arc<T>>,
    user: MacroAuthorizationExtractor<Auth, UserOrInternal>,
) -> Response {
    let user = user.authorization.user.macro_user_id;
    if let Err(e) = service.cancel_notion_import(&user).await {
        return error_response(e);
    }
    match service.notion_import_report(&user).await {
        Ok(report) => Json(report).into_response(),
        Err(e) => error_response(e),
    }
}

/// Report progress for one reviewed workspace source.
#[utoipa::path(get, path = "/import/workspaces/{source}", params(("source" = ImportSource, Path)), responses((status = 200, body = NotionImportReport)), tag = "import")]
#[tracing::instrument(skip(service, user), fields(user_id = %user.authorization.user.macro_user_id))]
pub async fn workspace_report_handler<T: WorkspaceImporter, Auth: MacroAuthorizationService>(
    State(service): State<Arc<T>>,
    user: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    Path(source): Path<String>,
) -> Response {
    let Ok(source) = ImportSource::from_str(&source) else {
        return unknown_source_response(&source);
    };
    match service
        .workspace_import_report(&user.authorization.user.macro_user_id, source)
        .await
    {
        Ok(report) => Json(report).into_response(),
        Err(error) => error_response(error),
    }
}

/// Set by the code-mode runtime on every request a program makes.
const CODE_EXECUTION_HEADER: &str = "x-macro-code-execution";

/// Whether the caller is a person in their own signed-in session: never an
/// agent, an API, SDK or MCP token, a bot, a service, or a code run.
pub(crate) fn is_person(
    origin: macro_authorization::CredentialOrigin,
    agent_attributed: bool,
    headers: &axum::http::HeaderMap,
) -> bool {
    origin == macro_authorization::CredentialOrigin::Session
        && !agent_attributed
        && !headers.contains_key(CODE_EXECUTION_HEADER)
}

/// A person approves this source's ready plan, in their own session (the
/// approval page, or a chat card): the plan is written as staged. Agents,
/// tokens and code runs are refused; approving is only ever a person's act.
#[utoipa::path(post, path = "/import/workspaces/{source}/approve", params(("source" = ImportSource, Path)), request_body = ApprovePlanRequest, responses((status = 200, body = NotionImportReport), (status = 403, description = "Not a person in their own session"), (status = 409, description = "No plan waiting for approval, or the plan changed since it was shown")), tag = "import")]
#[tracing::instrument(skip(service, user, headers), fields(user_id = %user.authorization.user.macro_user_id))]
pub async fn approve_workspace_handler<T: WorkspaceImporter, Auth: MacroAuthorizationService>(
    State(service): State<Arc<T>>,
    user: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    headers: axum::http::HeaderMap,
    Path(source): Path<String>,
    Json(request): Json<ApprovePlanRequest>,
) -> Response {
    let Ok(source) = ImportSource::from_str(&source) else {
        return unknown_source_response(&source);
    };
    let person = &user.authorization.user;
    if !is_person(person.origin.clone(), person.agent_id.is_some(), &headers) {
        return (
            StatusCode::FORBIDDEN,
            "Only you can approve an import, signed in to the workspace.",
        )
            .into_response();
    }
    match service
        .approve_plan(&person.macro_user_id, source, request.plan_id)
        .await
    {
        Ok(report) => Json(report).into_response(),
        Err(ImportError::NotReady(message)) => (StatusCode::CONFLICT, message).into_response(),
        Err(error) => error_response(error),
    }
}

/// Body for approving a plan: the plan the person was shown.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApprovePlanRequest {
    /// The `planId` of the report the person approved from.
    pub plan_id: Uuid,
}

/// Cancel this source's plan or write, keeping completed entities.
#[utoipa::path(post, path = "/import/workspaces/{source}/cancel", params(("source" = ImportSource, Path)), responses((status = 200, body = NotionImportReport)), tag = "import")]
#[tracing::instrument(skip(service, user), fields(user_id = %user.authorization.user.macro_user_id))]
pub async fn cancel_workspace_handler<T: WorkspaceImporter, Auth: MacroAuthorizationService>(
    State(service): State<Arc<T>>,
    user: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    Path(source): Path<String>,
) -> Response {
    let Ok(source) = ImportSource::from_str(&source) else {
        return unknown_source_response(&source);
    };
    let user = user.authorization.user.macro_user_id;
    if let Err(error) = service.cancel_workspace_import(&user, source).await {
        return error_response(error);
    }
    match service.workspace_import_report(&user, source).await {
        Ok(report) => Json(report).into_response(),
        Err(error) => error_response(error),
    }
}

/// Body for a one-click import of everything.
#[derive(Debug, Default, Deserialize, ToSchema)]
pub struct ImportEverythingRequest {
    /// Who sees what is imported: `team` (the default on a team) or
    /// `personal`. Ignored without a team, where everything is personal.
    #[serde(default)]
    pub sharing: Option<NotionSharing>,
}

/// Import everything a connected Notion, Linear or Jira workspace holds, in
/// one click and with no AI: every page, database and row, or every project
/// and issue, mapped one to one. Running it again adds only what is new.
/// Poll `GET /import/everything/{source}` for progress.
#[utoipa::path(
    post,
    path = "/import/everything/{source}",
    params(("source" = ImportSource, Path)),
    request_body = ImportEverythingRequest,
    responses(
        (status = 200, body = NotionImportReport, description = "The import started; where it stands"),
        (status = 400, description = "Unknown source, Slack, or AI sharing"),
        (status = 409, description = "An import from this workspace is already running"),
        (status = 500, description = "Internal server error"),
    ),
    tag = "import"
)]
#[tracing::instrument(skip(service, user, body), fields(user_id = %user.authorization.user.macro_user_id))]
pub async fn import_everything_handler<T: WorkspaceImporter, Auth: MacroAuthorizationService>(
    State(service): State<Arc<T>>,
    user: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    Path(source): Path<String>,
    body: Option<Json<ImportEverythingRequest>>,
) -> Response {
    let Ok(source) = ImportSource::from_str(&source) else {
        return unknown_source_response(&source);
    };
    if source == ImportSource::Slack {
        return (
            StatusCode::BAD_REQUEST,
            "Slack history cannot be read through a connected app; import a Slack export instead.",
        )
            .into_response();
    }
    let sharing = body.and_then(|Json(body)| body.sharing);
    if sharing == Some(NotionSharing::Ai) {
        return (
            StatusCode::BAD_REQUEST,
            "Importing everything shares with your team or keeps it personal.",
        )
            .into_response();
    }
    match service
        .import_everything(&user.authorization.user.macro_user_id, source, sharing)
        .await
    {
        Ok(report) => Json(report).into_response(),
        Err(ImportError::NotReady(message)) => (StatusCode::CONFLICT, message).into_response(),
        Err(error) => error_response(error),
    }
}

/// The person's one-click imports of every source, newest first.
#[utoipa::path(
    get,
    path = "/import/everything",
    responses(
        (status = 200, body = Vec<OneClickRun>),
        (status = 500, description = "Internal server error"),
    ),
    tag = "import"
)]
#[tracing::instrument(skip(service, user), fields(user_id = %user.authorization.user.macro_user_id))]
pub async fn one_click_runs_handler<T: WorkspaceImporter, Auth: MacroAuthorizationService>(
    State(service): State<Arc<T>>,
    user: MacroAuthorizationExtractor<Auth, UserOrInternal>,
) -> Response {
    match service
        .one_click_runs(&user.authorization.user.macro_user_id)
        .await
    {
        Ok(runs) => Json(runs).into_response(),
        Err(error) => error_response(error),
    }
}

/// Where one of the user's imports through a mapping stands: the mapping,
/// its estimate and, once approved, its progress.
#[utoipa::path(get, path = "/import/mapped/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = MappedImportReport), (status = 404, description = "No such import")), tag = "import")]
#[tracing::instrument(skip(service, user), fields(user_id = %user.authorization.user.macro_user_id))]
pub async fn mapped_report_handler<T: MappedImporter, Auth: MacroAuthorizationService>(
    State(service): State<Arc<T>>,
    user: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    Path(id): Path<Uuid>,
) -> Response {
    match service
        .mapped_import_report(&user.authorization.user.macro_user_id, id)
        .await
    {
        Ok(report) => Json(report).into_response(),
        Err(error) => error_response(error),
    }
}

/// Dismiss a proposed mapping or stop its copy; what was copied stays.
#[utoipa::path(post, path = "/import/mapped/{id}/cancel", params(("id" = Uuid, Path)), responses((status = 200, body = MappedImportReport), (status = 404, description = "No such import")), tag = "import")]
#[tracing::instrument(skip(service, user), fields(user_id = %user.authorization.user.macro_user_id))]
pub async fn cancel_mapped_handler<T: MappedImporter, Auth: MacroAuthorizationService>(
    State(service): State<Arc<T>>,
    user: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    Path(id): Path<Uuid>,
) -> Response {
    match service
        .cancel_mapped_import(&user.authorization.user.macro_user_id, id)
        .await
    {
        Ok(report) => Json(report).into_response(),
        Err(error) => error_response(error),
    }
}

/// Forget the records a stopped copy left to check, so the next import
/// writes them again (any that were written are then duplicated). Only the
/// person, signed in themselves, may ask: never an agent or a service.
/// Refused while an import from the app is running.
#[utoipa::path(post, path = "/import/mapped/{id}/retry-unconfirmed", params(("id" = Uuid, Path)), responses((status = 200, body = MappedImportReport), (status = 404, description = "No such import"), (status = 409, description = "An import from the app is running")), tag = "import")]
#[tracing::instrument(skip(service, user), fields(user_id = %user.authorization.macro_user_id))]
pub async fn retry_unconfirmed_handler<T: MappedImporter, Auth: MacroAuthorizationService>(
    State(service): State<Arc<T>>,
    user: MacroAuthorizationExtractor<Auth, UserOnly>,
    Path(id): Path<Uuid>,
) -> Response {
    // A user credential signed for a program (an agent's or a routine's
    // run, the SDK's) is the program, not the person deciding.
    if user.authorization.attribution() != macro_authorization::CredentialAttribution::Person {
        return StatusCode::FORBIDDEN.into_response();
    }
    match service
        .retry_unconfirmed(&user.authorization.macro_user_id, id)
        .await
    {
        Ok(report) => Json(report).into_response(),
        Err(ImportError::NotReady(message)) => (StatusCode::CONFLICT, message).into_response(),
        Err(error) => error_response(error),
    }
}

fn error_response(e: ImportError) -> Response {
    if let ImportError::Admission(error) = e {
        return error.into_response();
    }
    if matches!(e, ImportError::MappedImportNotFound) {
        return StatusCode::NOT_FOUND.into_response();
    }
    tracing::error!(error = ?e, "import request failed");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

fn unknown_source_response(source: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        format!("unknown import source: {source}"),
    )
        .into_response()
}

/// Get the authenticated user's import state: discovery runs plus visible
/// ledger rows.
#[utoipa::path(
    get,
    path = "/import/state",
    responses(
        (status = 200, description = "Current import state", body = ImportState),
        (status = 500, description = "Internal server error"),
    ),
    tag = "import"
)]
#[tracing::instrument(skip(service, user), fields(user_id = %user.authorization.user.macro_user_id))]
pub async fn get_state_handler<T: ImportService, Auth: MacroAuthorizationService>(
    State(service): State<Arc<T>>,
    user: MacroAuthorizationExtractor<Auth, UserOrInternal>,
) -> Response {
    match service.state(user.authorization.user.macro_user_id).await {
        Ok(state) => Json(state).into_response(),
        Err(e) => error_response(e),
    }
}

/// Accept staged imports (starts import jobs) and/or discard staged rows.
#[utoipa::path(
    post,
    path = "/import/run",
    request_body = RunImportRequest,
    responses(
        (status = 200, description = "Import run outcome", body = RunImportOutcome),
        (status = 500, description = "Internal server error"),
    ),
    tag = "import"
)]
#[tracing::instrument(skip(service, user, body), fields(user_id = %user.authorization.user.macro_user_id))]
pub async fn run_import_handler<T: ImportService, Auth: MacroAuthorizationService>(
    State(service): State<Arc<T>>,
    user: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    Json(body): Json<RunImportRequest>,
) -> Response {
    match service
        .run_import(
            user.authorization.user.macro_user_id,
            body.import_ids,
            body.discard_ids,
        )
        .await
    {
        Ok(outcome) => Json(outcome).into_response(),
        Err(e) => error_response(e),
    }
}

/// Discover candidates for user selection. Only Slack supports discovery.
#[utoipa::path(
    post,
    path = "/import/runs/{source}/discover",
    params(("source" = String, Path, description = "Import source")),
    responses(
        (status = 204, description = "Discovery accepted (idempotent)"),
        (status = 400, description = "Unknown import source or discovery not supported"),
        (status = 500, description = "Internal server error"),
    ),
    tag = "import"
)]
#[tracing::instrument(skip(service, user), fields(user_id = %user.authorization.user.macro_user_id))]
pub async fn discover_handler<T: ImportService, Auth: MacroAuthorizationService>(
    State(service): State<Arc<T>>,
    user: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    Path(source): Path<String>,
) -> Response {
    let Ok(source) = ImportSource::from_str(&source) else {
        return unknown_source_response(&source);
    };
    match service
        .start_discovery(user.authorization.user.macro_user_id, source)
        .await
    {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e @ ImportError::UnsupportedDiscovery(_)) => {
            (StatusCode::BAD_REQUEST, e.to_string()).into_response()
        }
        Err(e) => error_response(e),
    }
}
