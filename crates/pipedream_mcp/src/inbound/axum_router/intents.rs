//! The connect page's routes: a person, in their own session, reads the
//! connect a tool asked for and confirms its purpose before the provider's
//! flow starts. Never an agent, an API or MCP token, or a code run.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use chrono::{DateTime, Utc};
use macro_authorization::{
    CredentialOrigin, MacroAuthorizationExtractor, MacroAuthorizationService, UserOrInternal,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{PipedreamHandlerErr, PipedreamRouterState};
use crate::domain::models::{ConnectionIntent, ConnectionPurpose, IntentKind};
use crate::domain::ports::{
    ConnectionIntents, ConnectionStore, ConnectorDirectory, PipedreamConnect,
};

/// Set by the code-mode runtime on every request a program makes.
const CODE_EXECUTION_HEADER: &str = "x-macro-code-execution";

/// Whether the caller is a person in their own session, not automation.
pub(crate) fn is_person(
    origin: &CredentialOrigin,
    agent_attributed: bool,
    headers: &HeaderMap,
) -> bool {
    *origin == CredentialOrigin::Session
        && !agent_attributed
        && !headers.contains_key(CODE_EXECUTION_HEADER)
}

/// A connect a tool asked for, as the page shows it.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectIntentResponse {
    /// The intent, which the page passes to `/pipedream/mcp/complete`.
    pub id: Uuid,
    /// The app to connect.
    pub app_slug: String,
    /// The purpose asked for, or the one the person chose.
    pub purpose: ConnectionPurpose,
    /// Whether it can still be used.
    pub open: bool,
    /// When it stops working.
    pub expires_at: DateTime<Utc>,
}

/// The purpose the person chose on the page.
#[derive(Debug, Deserialize, ToSchema)]
pub struct ConfirmIntentRequest {
    /// Kept connected, or connected once to import.
    pub purpose: ConnectionPurpose,
}

fn view(
    intent: ConnectionIntent,
    now: DateTime<Utc>,
) -> Result<ConnectIntentResponse, PipedreamHandlerErr> {
    let (IntentKind::Connect, Some(purpose)) = (intent.kind, intent.purpose) else {
        return Err(PipedreamHandlerErr::NotFound);
    };
    Ok(ConnectIntentResponse {
        open: intent.is_open(now),
        id: intent.id,
        app_slug: intent.app_slug,
        purpose,
        expires_at: intent.expires_at,
    })
}

fn person<Auth: MacroAuthorizationService>(
    authorization: &MacroAuthorizationExtractor<Auth, UserOrInternal>,
    headers: &HeaderMap,
) -> Result<(), PipedreamHandlerErr> {
    let user = &authorization.authorization.user;
    if is_person(&user.origin, user.agent_id.is_some(), headers) {
        Ok(())
    } else {
        Err(PipedreamHandlerErr::NotAPerson)
    }
}

#[utoipa::path(
    get,
    path = "/pipedream/mcp/intents/{id}",
    tag = "pipedream-mcp",
    operation_id = "read_connection_intent",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, body = ConnectIntentResponse),
        (status = 403, body = model_error_response::ErrorResponse),
        (status = 404, body = model_error_response::ErrorResponse),
    )
)]
/// The connect a tool asked the signed-in person to finish. Another
/// person's, or a disconnect's, is not found.
#[tracing::instrument(skip_all, err, fields(intent_id = %id))]
pub async fn read_intent<S, P, Auth>(
    State(state): State<PipedreamRouterState<S, P, Auth>>,
    authorization: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<ConnectIntentResponse>, PipedreamHandlerErr>
where
    S: ConnectionStore + ConnectionIntents,
    P: PipedreamConnect + ConnectorDirectory,
    Auth: MacroAuthorizationService,
{
    person(&authorization, &headers)?;
    let user = &authorization.authorization.user.macro_user_id;
    let intent = state
        .store
        .intent(id, user)
        .await?
        .ok_or(PipedreamHandlerErr::NotFound)?;
    Ok(Json(view(intent, Utc::now())?))
}

#[utoipa::path(
    post,
    path = "/pipedream/mcp/intents/{id}/confirm",
    tag = "pipedream-mcp",
    operation_id = "confirm_connection_intent",
    params(("id" = Uuid, Path)),
    request_body = ConfirmIntentRequest,
    responses(
        (status = 200, body = ConnectIntentResponse),
        (status = 403, body = model_error_response::ErrorResponse),
        (status = 404, body = model_error_response::ErrorResponse),
    )
)]
/// The signed-in person confirms (or changes) the purpose before the
/// provider's flow starts. An expired or used intent is not found.
#[tracing::instrument(skip_all, err, fields(intent_id = %id))]
pub async fn confirm_intent<S, P, Auth>(
    State(state): State<PipedreamRouterState<S, P, Auth>>,
    authorization: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<ConfirmIntentRequest>,
) -> Result<Json<ConnectIntentResponse>, PipedreamHandlerErr>
where
    S: ConnectionStore + ConnectionIntents,
    P: PipedreamConnect + ConnectorDirectory,
    Auth: MacroAuthorizationService,
{
    person(&authorization, &headers)?;
    let user = &authorization.authorization.user.macro_user_id;
    let now = Utc::now();
    let intent = state
        .store
        .confirm(id, user, body.purpose, now)
        .await?
        .ok_or(PipedreamHandlerErr::NotFound)?;
    Ok(Json(view(intent, now)?))
}
