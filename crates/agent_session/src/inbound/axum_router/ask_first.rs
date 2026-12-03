//! Thin transport adapters for each person's Ask first choice.

use axum::{Json, Router, extract::State, http::HeaderMap, routing::get};
use entity_access::domain::ports::EntityAccessService;
use macro_authorization::{
    ActingUser, MacroAuthorizationExtractor, MacroAuthorizationService, UserOnly, is_program_run,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{AgentSessionApiError, AgentSessionRouterState};
use crate::domain::ask_first::AskFirstSettings;
use crate::domain::error::AgentSessionError;

/// The caller's Ask first route. Mount at the root.
pub fn agent_ask_first_router<T, Access, Auth, S>(
    state: AgentSessionRouterState<T, Access, Auth>,
) -> Router<S>
where
    T: AskFirstSettings,
    Access: EntityAccessService,
    Auth: MacroAuthorizationService,
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route(
            "/agent-ask-first",
            get(get_ask_first::<T, Access, Auth>).put(put_ask_first::<T, Access, Auth>),
        )
        .with_state(state)
}

/// Whether the AI asks the caller before it changes anything in a turn they prompted.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AskFirstBody {
    /// Ask before creating, changing, sending or writing anything. Deletes always ask.
    pub ask_first: bool,
}

#[utoipa::path(
    get,
    path = "/agent-ask-first",
    tag = "agent-sessions",
    operation_id = "get_agent_ask_first",
    responses(
        (status = 200, body = AskFirstBody),
        (status = 401, body = String),
        (status = 500, body = String),
    )
)]
/// Read whether the AI asks the caller first. Off for a caller who never chose.
#[tracing::instrument(skip_all, fields(actor = %caller.acting_entity()), err(Debug))]
pub async fn get_ask_first<
    T: AskFirstSettings,
    Access: EntityAccessService,
    Auth: MacroAuthorizationService,
>(
    State(state): State<AgentSessionRouterState<T, Access, Auth>>,
    caller: MacroAuthorizationExtractor<Auth, ActingUser>,
) -> Result<Json<AskFirstBody>, AgentSessionApiError> {
    let ask_first = state
        .service
        .asks_first(&caller.authorization.user.macro_user_id)
        .await?;
    Ok(Json(AskFirstBody { ask_first }))
}

#[utoipa::path(
    put,
    path = "/agent-ask-first",
    tag = "agent-sessions",
    operation_id = "put_agent_ask_first",
    request_body = AskFirstBody,
    responses(
        (status = 200, body = AskFirstBody),
        (status = 401, body = String),
        (status = 403, body = String, description = "An agent's program turning Ask first off"),
        (status = 500, body = String),
    )
)]
/// Set whether the AI asks the caller first. Only a person turns it off: an
/// agent's program that could would approve its own changes.
#[tracing::instrument(skip_all, fields(ask_first = request.ask_first), err(Debug))]
pub async fn put_ask_first<
    T: AskFirstSettings,
    Access: EntityAccessService,
    Auth: MacroAuthorizationService,
>(
    State(state): State<AgentSessionRouterState<T, Access, Auth>>,
    caller: MacroAuthorizationExtractor<Auth, UserOnly>,
    headers: HeaderMap,
    Json(request): Json<AskFirstBody>,
) -> Result<Json<AskFirstBody>, AgentSessionApiError> {
    if !request.ask_first && is_program_run(caller.authorization.attribution(), &headers) {
        return Err(AgentSessionError::Forbidden.into());
    }
    state
        .service
        .set_asks_first(&caller.authorization.macro_user_id, request.ask_first)
        .await?;
    Ok(Json(request))
}
