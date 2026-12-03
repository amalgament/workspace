//! Authenticated HTTP routes mounted at `/code/projects`.

use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::{FromRef, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use entity_access::domain::ports::EntityAccessService;
use macro_authorization::{
    MacroAuthorizationExtractor, MacroAuthorizationService, MacroAuthorizationState, UserOrInternal,
};
use macro_user_id::user_id::MacroUserIdStr;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::domain::models::{CodeProjectError, ProjectKind};
use crate::domain::service::CodeProjectService;

/// Resolves the authenticated caller's active team. The production adapter
/// delegates to the same entity-access method used by workers.
#[async_trait]
pub trait ProjectTeamLookup: Send + Sync + 'static {
    async fn caller_team(
        &self,
        user: &MacroUserIdStr<'_>,
    ) -> Result<Option<Uuid>, CodeProjectError>;
}

#[async_trait]
impl<T: EntityAccessService> ProjectTeamLookup for T {
    async fn caller_team(
        &self,
        user: &MacroUserIdStr<'_>,
    ) -> Result<Option<Uuid>, CodeProjectError> {
        self.get_user_team(user)
            .await
            .map(|team| team.map(|info| info.team_id))
            .map_err(|error| CodeProjectError::Storage(error.to_string()))
    }
}

pub struct ProjectRouterState<Access, Auth> {
    service: Arc<CodeProjectService>,
    access: Arc<Access>,
    authorization: MacroAuthorizationState<Auth>,
}

impl<Access, Auth> Clone for ProjectRouterState<Access, Auth> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            access: self.access.clone(),
            authorization: self.authorization.clone(),
        }
    }
}

impl<Access, Auth> ProjectRouterState<Access, Auth> {
    pub fn new(
        service: Arc<CodeProjectService>,
        access: Arc<Access>,
        authorization: MacroAuthorizationState<Auth>,
    ) -> Self {
        Self {
            service,
            access,
            authorization,
        }
    }
}

impl<Access, Auth> FromRef<ProjectRouterState<Access, Auth>> for MacroAuthorizationState<Auth> {
    fn from_ref(state: &ProjectRouterState<Access, Auth>) -> Self {
        state.authorization.clone()
    }
}

#[derive(Debug)]
pub struct ProjectApiError(pub CodeProjectError);

impl IntoResponse for ProjectApiError {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            CodeProjectError::NotFound => StatusCode::NOT_FOUND,
            CodeProjectError::Forbidden => StatusCode::FORBIDDEN,
            CodeProjectError::Conflict { .. }
            | CodeProjectError::MainMoved { .. }
            | CodeProjectError::DraftMerged => StatusCode::CONFLICT,
            CodeProjectError::Limit(_) => StatusCode::PAYLOAD_TOO_LARGE,
            CodeProjectError::Invalid(_) => StatusCode::BAD_REQUEST,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let body = match self.0 {
            CodeProjectError::Conflict { current_head }
            | CodeProjectError::MainMoved { current_head } => {
                json!({"error": "stale", "current_head": current_head})
            }
            error if status.is_server_error() => {
                let _ = error;
                tracing::warn!("code project operation failed");
                json!({"error": "internal"})
            }
            error => json!({"error": error.to_string()}),
        };
        (status, Json(body)).into_response()
    }
}

impl From<CodeProjectError> for ProjectApiError {
    fn from(error: CodeProjectError) -> Self {
        Self(error)
    }
}

async fn team<Access: ProjectTeamLookup, Auth: MacroAuthorizationService>(
    state: &ProjectRouterState<Access, Auth>,
    user: &MacroUserIdStr<'_>,
) -> Result<Uuid, ProjectApiError> {
    state
        .access
        .caller_team(user)
        .await?
        .ok_or(ProjectApiError(CodeProjectError::NotFound))
}

#[derive(Deserialize)]
pub struct Create {
    kind: ProjectKind,
    name: String,
}
#[derive(Deserialize)]
pub struct RefQuery {
    #[serde(rename = "ref")]
    reference: Option<String>,
    path: Option<String>,
    limit: Option<i64>,
}
#[derive(Deserialize)]
pub struct Read {
    paths: Vec<String>,
    #[serde(rename = "ref")]
    reference: Option<String>,
}
#[derive(Deserialize)]
pub struct Change {
    path: String,
    content: Option<String>,
    delete: Option<bool>,
    encoding: Option<String>,
}
#[derive(Deserialize)]
pub struct Write {
    base_sha: Option<String>,
    branch: Option<String>,
    changes: Vec<Change>,
    message: String,
}
#[derive(Deserialize)]
pub struct Diff {
    from: String,
    to: String,
    paths: Option<String>,
}
#[derive(Deserialize)]
pub struct Restore {
    sha: String,
    base_sha: String,
    message: String,
}
#[derive(Deserialize)]
pub struct Draft {
    draft: String,
}
#[derive(Deserialize)]
pub struct Merge {
    draft: String,
    /// The draft version the person looked at; a draft that moved since is
    /// refused.
    head: String,
}
#[derive(Deserialize)]
pub struct Export {
    format: String,
    #[serde(rename = "ref")]
    reference: Option<String>,
}
#[derive(Serialize)]
pub struct FileContent {
    path: String,
    content: Option<String>,
    encoding: Option<&'static str>,
}

async fn create<A: ProjectTeamLookup, H: MacroAuthorizationService>(
    State(s): State<ProjectRouterState<A, H>>,
    user: MacroAuthorizationExtractor<H, UserOrInternal>,
    Json(body): Json<Create>,
) -> Result<impl IntoResponse, ProjectApiError> {
    let actor = &user.authorization.user.macro_user_id;
    let team = team(&s, actor).await?;
    Ok((
        StatusCode::CREATED,
        Json(
            s.service
                .create(team, actor.0.as_ref(), body.kind, &body.name)
                .await?,
        ),
    ))
}
async fn list<A: ProjectTeamLookup, H: MacroAuthorizationService>(
    State(s): State<ProjectRouterState<A, H>>,
    user: MacroAuthorizationExtractor<H, UserOrInternal>,
) -> Result<impl IntoResponse, ProjectApiError> {
    Ok(Json(
        s.service
            .list(team(&s, &user.authorization.user.macro_user_id).await?)
            .await?,
    ))
}
async fn get_project<A: ProjectTeamLookup, H: MacroAuthorizationService>(
    State(s): State<ProjectRouterState<A, H>>,
    user: MacroAuthorizationExtractor<H, UserOrInternal>,
    Path(id): Path<Uuid>,
) -> Result<impl IntoResponse, ProjectApiError> {
    Ok(Json(
        s.service
            .get(team(&s, &user.authorization.user.macro_user_id).await?, id)
            .await?,
    ))
}
/// Whether and how the project runs: its worker, and why its newest version
/// cannot run when it cannot.
async fn run_state<A: ProjectTeamLookup, H: MacroAuthorizationService>(
    State(s): State<ProjectRouterState<A, H>>,
    user: MacroAuthorizationExtractor<H, UserOrInternal>,
    Path(id): Path<Uuid>,
) -> Result<impl IntoResponse, ProjectApiError> {
    Ok(Json(
        s.service
            .run_state(team(&s, &user.authorization.user.macro_user_id).await?, id)
            .await?,
    ))
}
async fn files<A: ProjectTeamLookup, H: MacroAuthorizationService>(
    State(s): State<ProjectRouterState<A, H>>,
    user: MacroAuthorizationExtractor<H, UserOrInternal>,
    Path(id): Path<Uuid>,
    Query(query): Query<RefQuery>,
) -> Result<impl IntoResponse, ProjectApiError> {
    let tree = s
        .service
        .list_files_under(
            team(&s, &user.authorization.user.macro_user_id).await?,
            id,
            query.reference.as_deref(),
            query.path.as_deref(),
        )
        .await?;
    Ok(Json(tree))
}
async fn read<A: ProjectTeamLookup, H: MacroAuthorizationService>(
    State(s): State<ProjectRouterState<A, H>>,
    user: MacroAuthorizationExtractor<H, UserOrInternal>,
    Path(id): Path<Uuid>,
    Json(body): Json<Read>,
) -> Result<impl IntoResponse, ProjectApiError> {
    if body.paths.len() > 20 {
        return Err(CodeProjectError::Limit("files per read").into());
    }
    let team = team(&s, &user.authorization.user.macro_user_id).await?;
    let mut files = Vec::new();
    let mut total = 0usize;
    for path in body.paths {
        let content = s
            .service
            .read_file(team, id, body.reference.as_deref(), &path)
            .await?;
        total += content.as_ref().map_or(0, Vec::len);
        if total > 8 * 1024 * 1024 {
            return Err(CodeProjectError::Limit("read size").into());
        }
        let encoded = content.map(crate::inbound::encode_file);
        files.push(FileContent {
            path,
            content: encoded.as_ref().map(|(content, _)| content.clone()),
            encoding: encoded.map(|(_, encoding)| encoding),
        });
    }
    Ok(Json(files))
}
async fn write<A: ProjectTeamLookup, H: MacroAuthorizationService>(
    State(s): State<ProjectRouterState<A, H>>,
    user: MacroAuthorizationExtractor<H, UserOrInternal>,
    Path(id): Path<Uuid>,
    Json(body): Json<Write>,
) -> Result<impl IntoResponse, ProjectApiError> {
    let actor = &user.authorization.user.macro_user_id;
    let team = team(&s, actor).await?;
    let changes: Vec<_> = body
        .changes
        .into_iter()
        .map(|change| {
            crate::inbound::decode_change(
                change.path,
                change.content,
                change.delete,
                change.encoding.as_deref(),
            )
        })
        .collect::<Result<_, _>>()?;
    let sha = s
        .service
        .write_and_commit(
            team,
            id,
            actor.0.as_ref(),
            body.branch.as_deref().unwrap_or("main"),
            body.base_sha.as_deref(),
            &changes,
            &body.message,
            "chat",
        )
        .await?;
    Ok(Json(json!({"sha": sha})))
}
async fn history<A: ProjectTeamLookup, H: MacroAuthorizationService>(
    State(s): State<ProjectRouterState<A, H>>,
    user: MacroAuthorizationExtractor<H, UserOrInternal>,
    Path(id): Path<Uuid>,
    Query(query): Query<RefQuery>,
) -> Result<impl IntoResponse, ProjectApiError> {
    let commits = s
        .service
        .history(
            team(&s, &user.authorization.user.macro_user_id).await?,
            id,
            query.reference.as_deref(),
            query.limit.unwrap_or(20),
        )
        .await?;
    Ok(Json(commits))
}
async fn diff<A: ProjectTeamLookup, H: MacroAuthorizationService>(
    State(s): State<ProjectRouterState<A, H>>,
    user: MacroAuthorizationExtractor<H, UserOrInternal>,
    Path(id): Path<Uuid>,
    Query(query): Query<Diff>,
) -> Result<impl IntoResponse, ProjectApiError> {
    let paths: Vec<String> = query.paths.as_deref().map_or_else(Vec::new, |paths| {
        paths.split(',').map(str::to_owned).collect()
    });
    Ok(Json(json!({"diff": s.service.diff_paths(
        team(&s, &user.authorization.user.macro_user_id).await?, id,
        &query.from, &query.to, &paths,
    ).await?})))
}
async fn restore<A: ProjectTeamLookup, H: MacroAuthorizationService>(
    State(s): State<ProjectRouterState<A, H>>,
    user: MacroAuthorizationExtractor<H, UserOrInternal>,
    Path(id): Path<Uuid>,
    Json(body): Json<Restore>,
) -> Result<impl IntoResponse, ProjectApiError> {
    let actor = &user.authorization.user.macro_user_id;
    Ok(Json(
        json!({"sha": s.service.restore(team(&s, actor).await?, id, actor.0.as_ref(), &body.sha, &body.base_sha, &body.message).await?}),
    ))
}
async fn create_draft<A: ProjectTeamLookup, H: MacroAuthorizationService>(
    State(s): State<ProjectRouterState<A, H>>,
    user: MacroAuthorizationExtractor<H, UserOrInternal>,
    Path(id): Path<Uuid>,
) -> Result<impl IntoResponse, ProjectApiError> {
    let actor = &user.authorization.user.macro_user_id;
    Ok((
        StatusCode::CREATED,
        Json(
            s.service
                .create_draft(team(&s, actor).await?, id, actor.0.as_ref())
                .await?,
        ),
    ))
}
async fn list_drafts<A: ProjectTeamLookup, H: MacroAuthorizationService>(
    State(s): State<ProjectRouterState<A, H>>,
    user: MacroAuthorizationExtractor<H, UserOrInternal>,
    Path(id): Path<Uuid>,
) -> Result<impl IntoResponse, ProjectApiError> {
    let team = team(&s, &user.authorization.user.macro_user_id).await?;
    // Each draft with the version it is at now, which using it must name.
    let mut drafts = Vec::new();
    for draft in s.service.list_drafts(team, id).await? {
        let head = s.service.branch_head(team, id, &draft.branch).await?;
        let mut entry = json!(draft);
        entry["head_sha"] = json!(head);
        drafts.push(entry);
    }
    Ok(Json(drafts))
}
async fn merge_draft<A: ProjectTeamLookup, H: MacroAuthorizationService>(
    State(s): State<ProjectRouterState<A, H>>,
    user: MacroAuthorizationExtractor<H, UserOrInternal>,
    Path(id): Path<Uuid>,
    Json(body): Json<Merge>,
) -> Result<impl IntoResponse, ProjectApiError> {
    let actor = &user.authorization.user.macro_user_id;
    Ok(Json(
        json!({"sha": s.service.merge_draft(team(&s, actor).await?, id, actor.0.as_ref(), &body.draft, &body.head).await?}),
    ))
}
async fn drop_draft<A: ProjectTeamLookup, H: MacroAuthorizationService>(
    State(s): State<ProjectRouterState<A, H>>,
    user: MacroAuthorizationExtractor<H, UserOrInternal>,
    Path(id): Path<Uuid>,
    Json(body): Json<Draft>,
) -> Result<impl IntoResponse, ProjectApiError> {
    s.service
        .drop_draft(
            team(&s, &user.authorization.user.macro_user_id).await?,
            id,
            &body.draft,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn delete_project<A: ProjectTeamLookup, H: MacroAuthorizationService>(
    State(s): State<ProjectRouterState<A, H>>,
    user: MacroAuthorizationExtractor<H, UserOrInternal>,
    Path(id): Path<Uuid>,
) -> Result<impl IntoResponse, ProjectApiError> {
    let actor = &user.authorization.user.macro_user_id;
    s.service
        .soft_delete(team(&s, actor).await?, id, actor.0.as_ref())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn export<A: ProjectTeamLookup, H: MacroAuthorizationService>(
    State(s): State<ProjectRouterState<A, H>>,
    user: MacroAuthorizationExtractor<H, UserOrInternal>,
    Path(id): Path<Uuid>,
    Query(query): Query<Export>,
) -> Result<impl IntoResponse, ProjectApiError> {
    let bytes = s
        .service
        .export(
            team(&s, &user.authorization.user.macro_user_id).await?,
            id,
            query.reference.as_deref(),
            &query.format,
        )
        .await?;
    let content_type = if query.format == "zip" {
        "application/zip"
    } else {
        "application/octet-stream"
    };
    Ok(([(axum::http::header::CONTENT_TYPE, content_type)], bytes))
}

/// Where the routes are served, relative to the API root.
pub const PROJECTS_PATH: &str = "/code/projects";

/// The project routes nested at [`PROJECTS_PATH`], ready to merge at the API
/// root (never inside another nest such as `/agent-sessions`).
pub fn mounted_projects_router<A, H, S>(state: ProjectRouterState<A, H>) -> Router<S>
where
    A: ProjectTeamLookup,
    H: MacroAuthorizationService,
    S: Clone + Send + Sync + 'static,
{
    Router::new().nest(PROJECTS_PATH, projects_router(state))
}

/// The project routes, relative to [`PROJECTS_PATH`].
pub fn projects_router<A, H, S>(state: ProjectRouterState<A, H>) -> Router<S>
where
    A: ProjectTeamLookup,
    H: MacroAuthorizationService,
    S: Send + Sync + 'static,
{
    Router::new()
        .route("/", get(list::<A, H>).post(create::<A, H>))
        .route(
            "/{id}",
            get(get_project::<A, H>).delete(delete_project::<A, H>),
        )
        .route(
            "/{id}/files",
            get(files::<A, H>).post(read::<A, H>).put(write::<A, H>),
        )
        .route("/{id}/run-state", get(run_state::<A, H>))
        .route("/{id}/history", get(history::<A, H>))
        .route("/{id}/diff", get(diff::<A, H>))
        .route("/{id}/export", get(export::<A, H>))
        .route("/{id}/restore", post(restore::<A, H>))
        .route(
            "/{id}/drafts",
            get(list_drafts::<A, H>).post(create_draft::<A, H>),
        )
        .route("/{id}/drafts/merge", post(merge_draft::<A, H>))
        .route("/{id}/drafts/drop", post(drop_draft::<A, H>))
        .layer(axum::extract::DefaultBodyLimit::max(10 * 1024 * 1024))
        .with_state(state)
}

#[cfg(test)]
mod test;
