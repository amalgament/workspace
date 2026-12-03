//! `/content` routes for the Content app's screens: the same use cases the
//! tools call, as the signed-in person.

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{FromRef, Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use macro_authorization::{
    MacroAuthorizationExtractor, MacroAuthorizationService, MacroAuthorizationState, UserOnly,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::view::{AccountView, PostView};
use crate::domain::models::{ContentError, NewPost, PostChange, PostFilter, PostId};
use crate::domain::service::ContentScheduler;

/// Router state.
pub struct ContentRouterState<Auth> {
    /// The content scheduler.
    pub service: Arc<dyn ContentScheduler>,
    /// Authorization state for the request extractors.
    pub authorization_state: MacroAuthorizationState<Auth>,
}

impl<Auth> Clone for ContentRouterState<Auth> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            authorization_state: self.authorization_state.clone(),
        }
    }
}

impl<Auth> FromRef<ContentRouterState<Auth>> for MacroAuthorizationState<Auth> {
    fn from_ref(state: &ContentRouterState<Auth>) -> Self {
        state.authorization_state.clone()
    }
}

/// The `/content` routes.
pub fn content_router<Auth, S>(state: ContentRouterState<Auth>) -> Router<S>
where
    Auth: MacroAuthorizationService,
    S: Send + Sync + Clone + 'static,
{
    Router::new()
        .route("/content/accounts", get(accounts::<Auth>))
        .route("/content/posts", get(list::<Auth>).post(create::<Auth>))
        .route("/content/posts/{id}", get(read::<Auth>).patch(edit::<Auth>))
        .route("/content/posts/{id}/cancel", post(cancel::<Auth>))
        .route("/content/posts/{id}/retry", post(retry::<Auth>))
        .with_state(state)
}

type User<Auth> = MacroAuthorizationExtractor<Auth, UserOnly>;

fn failure(error: &ContentError) -> Response {
    let (status, code) = match error {
        ContentError::NotFound => (StatusCode::NOT_FOUND, "not_found"),
        ContentError::Disabled => (StatusCode::NOT_FOUND, "not_available"),
        ContentError::Closed(_) => (StatusCode::CONFLICT, "closed"),
        ContentError::Invalid(_) => (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
        ContentError::Internal(report) => {
            tracing::error!(error = ?report, "content scheduler failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal")
        }
    };
    let message = match error {
        ContentError::Internal(_) => "The content scheduler failed; try again shortly.".to_owned(),
        other => other.to_string(),
    };
    (
        status,
        Json(serde_json::json!({ "code": code, "message": message })),
    )
        .into_response()
}

fn respond<T: Serialize>(result: Result<T, ContentError>) -> Response {
    match result {
        Ok(body) => Json(body).into_response(),
        Err(error) => failure(&error),
    }
}

async fn accounts<Auth: MacroAuthorizationService>(
    State(state): State<ContentRouterState<Auth>>,
    user: User<Auth>,
) -> Response {
    let result = state
        .service
        .accounts(&user.authorization.macro_user_id)
        .await
        .map(|accounts| {
            accounts
                .into_iter()
                .map(AccountView::from)
                .collect::<Vec<_>>()
        });
    respond(result)
}

async fn list<Auth: MacroAuthorizationService>(
    State(state): State<ContentRouterState<Auth>>,
    user: User<Auth>,
    Query(filter): Query<PostFilter>,
) -> Response {
    let result = state
        .service
        .list(&user.authorization.macro_user_id, &filter)
        .await
        .map(|posts| posts.into_iter().map(PostView::from).collect::<Vec<_>>());
    respond(result)
}

async fn create<Auth: MacroAuthorizationService>(
    State(state): State<ContentRouterState<Auth>>,
    user: User<Auth>,
    Json(post): Json<NewPost>,
) -> Response {
    let result = state
        .service
        .create(&user.authorization.macro_user_id, post)
        .await
        .map(PostView::from);
    respond(result)
}

async fn read<Auth: MacroAuthorizationService>(
    State(state): State<ContentRouterState<Auth>>,
    user: User<Auth>,
    Path(id): Path<Uuid>,
) -> Response {
    let result = state
        .service
        .get(&user.authorization.macro_user_id, PostId(id))
        .await
        .map(PostView::from);
    respond(result)
}

async fn edit<Auth: MacroAuthorizationService>(
    State(state): State<ContentRouterState<Auth>>,
    user: User<Auth>,
    Path(id): Path<Uuid>,
    Json(change): Json<PostChange>,
) -> Response {
    let result = state
        .service
        .edit(&user.authorization.macro_user_id, PostId(id), change)
        .await
        .map(PostView::from);
    respond(result)
}

async fn cancel<Auth: MacroAuthorizationService>(
    State(state): State<ContentRouterState<Auth>>,
    user: User<Auth>,
    Path(id): Path<Uuid>,
) -> Response {
    let result = state
        .service
        .cancel(&user.authorization.macro_user_id, PostId(id))
        .await
        .map(PostView::from);
    respond(result)
}

/// A retry's body: optional.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RetryRequest {
    /// The person checked each account that may have it, and it is not
    /// there.
    #[serde(default)]
    checked_platform: bool,
}

async fn retry<Auth: MacroAuthorizationService>(
    State(state): State<ContentRouterState<Auth>>,
    user: User<Auth>,
    Path(id): Path<Uuid>,
    body: Option<Json<RetryRequest>>,
) -> Response {
    let checked = body.is_some_and(|Json(body)| body.checked_platform);
    let result = state
        .service
        .retry(&user.authorization.macro_user_id, PostId(id), checked)
        .await
        .map(PostView::from);
    respond(result)
}
