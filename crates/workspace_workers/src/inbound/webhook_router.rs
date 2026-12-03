//! Webhook routes. [`worker_webhooks_router`] is for the people who manage
//! a worker's webhook, from their own signed-in session only, and mounts
//! beside the `/workers` routes. [`worker_webhook_calls_router`] is the
//! public route a sender calls, `POST /workers/hooks/{token}`; it takes
//! nothing but the token in its path, and mounts on the public listener
//! (never the private run-call one).
//!
//! A call answers 202 with the run's id at once and the run goes on in the
//! background under the unattended profile (5 minutes): senders such as
//! Zapier give up on, and retry, a call that answers slowly, which would
//! start the worker again. A refusal found after the call was taken (the
//! run limits, the meter) is stored as a run, as for every other trigger.
//! Each call past its size, content type and token checks is recorded as
//! received first; a repeat (its `Idempotency-Key`, `X-Request-Id` or
//! `X-Event-Id` header, else its body within ten minutes) answers the
//! original run's id and starts nothing.

#[cfg(test)]
mod test;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::extract::{FromRef, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use macro_authorization::{
    CredentialOrigin, MacroAuthorizationExtractor, MacroAuthorizationService,
    MacroAuthorizationState, MacroUserAuthentication, UserOrInternal,
};
use serde::Serialize;
use serde_json::{Map, Value};
use tracing::Instrument;
use utoipa::OpenApi;
use uuid::Uuid;

use super::axum_router::{WorkerErrorResponse, WorkersApiError};
use crate::domain::models::WorkerError;
use crate::domain::webhook::models::{
    CreatedWebhook, IDEMPOTENCY_HEADERS, IncomingCall, MAX_WEBHOOK_BODY_BYTES,
    WEBHOOK_CONTENT_TYPES, WebhookRefusal, WebhookStatus, WorkerWebhook,
};
use crate::domain::webhook::ports::WorkerWebhookService;

/// Where a webhook's calls go, below the workers mount.
pub const WEBHOOK_CALL_PATH: &str = "/hooks/{token}";

/// Router state for the webhook management routes.
pub struct WorkerWebhooksRouterState<Hooks, Authorization> {
    hooks: Arc<Hooks>,
    authorization_state: MacroAuthorizationState<Authorization>,
}

impl<Hooks, Authorization> Clone for WorkerWebhooksRouterState<Hooks, Authorization> {
    fn clone(&self) -> Self {
        Self {
            hooks: self.hooks.clone(),
            authorization_state: self.authorization_state.clone(),
        }
    }
}

impl<Hooks, Authorization> WorkerWebhooksRouterState<Hooks, Authorization> {
    /// Router state from the webhook service and authorization.
    pub fn new(
        hooks: Arc<Hooks>,
        authorization_state: MacroAuthorizationState<Authorization>,
    ) -> Self {
        Self {
            hooks,
            authorization_state,
        }
    }
}

impl<Hooks, Authorization> FromRef<WorkerWebhooksRouterState<Hooks, Authorization>>
    for MacroAuthorizationState<Authorization>
{
    fn from_ref(state: &WorkerWebhooksRouterState<Hooks, Authorization>) -> Self {
        state.authorization_state.clone()
    }
}

/// A webhook just turned on or rotated. The token, and the path that
/// carries it, are shown only here.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreatedWorkerWebhook {
    /// The webhook.
    pub webhook: WorkerWebhook,
    /// The secret its address carries.
    pub token: String,
    /// The address's path below the workers routes:
    /// `/workers/hooks/{token}`.
    pub path: String,
}

impl From<CreatedWebhook> for CreatedWorkerWebhook {
    fn from(created: CreatedWebhook) -> Self {
        Self {
            path: format!("/workers/hooks/{}", created.token),
            webhook: created.webhook,
            token: created.token,
        }
    }
}

/// Only the person, signed in themselves, manages a webhook: never an API
/// token, an agent, the AI's tools or an automation acting for them.
fn manager(
    person: &MacroUserAuthentication,
) -> Result<macro_user_id::user_id::MacroUserIdStr<'static>, WorkersApiError> {
    if person.origin != CredentialOrigin::Session || person.agent_id.is_some() {
        return Err(WorkersApiError(WorkerError::Forbidden));
    }
    Ok(person.macro_user_id.clone())
}

/// Whether the worker takes webhook calls (its owner, or the team's owners
/// and admins).
#[utoipa::path(get, tag = "workers", operation_id = "get_worker_webhook", path = "/workers/{id}/webhook",
    params(("id" = uuid::Uuid, Path, description = "The worker")),
    responses((status = 200, body = WebhookStatus), (status = 401),
        (status = 403, body = WorkerErrorResponse), (status = 404, body = WorkerErrorResponse),
        (status = 500, body = WorkerErrorResponse)))]
pub async fn get_webhook_handler<Hooks, Authorization>(
    State(state): State<WorkerWebhooksRouterState<Hooks, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Path(id): Path<Uuid>,
) -> Result<Json<WebhookStatus>, WorkersApiError>
where
    Hooks: WorkerWebhookService,
    Authorization: MacroAuthorizationService,
{
    let person = manager(&user.authorization.user)?;
    Ok(Json(state.hooks.status(id, person).await?))
}

/// Turn on the worker's webhook. Its calls run the worker as the caller,
/// on the version they approved to run on its own. The token is answered
/// once.
#[utoipa::path(post, tag = "workers", operation_id = "enable_worker_webhook", path = "/workers/{id}/webhook",
    params(("id" = uuid::Uuid, Path, description = "The worker")),
    responses((status = 201, body = CreatedWorkerWebhook), (status = 400, body = WorkerErrorResponse),
        (status = 401), (status = 403, body = WorkerErrorResponse),
        (status = 404, body = WorkerErrorResponse), (status = 500, body = WorkerErrorResponse)))]
pub async fn enable_webhook_handler<Hooks, Authorization>(
    State(state): State<WorkerWebhooksRouterState<Hooks, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Path(id): Path<Uuid>,
) -> Result<(StatusCode, Json<CreatedWorkerWebhook>), WorkersApiError>
where
    Hooks: WorkerWebhookService,
    Authorization: MacroAuthorizationService,
{
    let person = manager(&user.authorization.user)?;
    let created = state.hooks.enable(id, person).await?;
    Ok((StatusCode::CREATED, Json(created.into())))
}

/// Give the webhook a new token; the old address stops at once. The new
/// token is answered once.
#[utoipa::path(post, tag = "workers", operation_id = "rotate_worker_webhook", path = "/workers/{id}/webhook/rotate",
    params(("id" = uuid::Uuid, Path, description = "The worker")),
    responses((status = 200, body = CreatedWorkerWebhook), (status = 401),
        (status = 403, body = WorkerErrorResponse), (status = 404, body = WorkerErrorResponse),
        (status = 500, body = WorkerErrorResponse)))]
pub async fn rotate_webhook_handler<Hooks, Authorization>(
    State(state): State<WorkerWebhooksRouterState<Hooks, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Path(id): Path<Uuid>,
) -> Result<Json<CreatedWorkerWebhook>, WorkersApiError>
where
    Hooks: WorkerWebhookService,
    Authorization: MacroAuthorizationService,
{
    let person = manager(&user.authorization.user)?;
    Ok(Json(state.hooks.rotate(id, person).await?.into()))
}

/// Turn the webhook off; its address stops for good.
#[utoipa::path(delete, tag = "workers", operation_id = "disable_worker_webhook", path = "/workers/{id}/webhook",
    params(("id" = uuid::Uuid, Path, description = "The worker")),
    responses((status = 204), (status = 401), (status = 403, body = WorkerErrorResponse),
        (status = 404, body = WorkerErrorResponse), (status = 500, body = WorkerErrorResponse)))]
pub async fn disable_webhook_handler<Hooks, Authorization>(
    State(state): State<WorkerWebhooksRouterState<Hooks, Authorization>>,
    user: MacroAuthorizationExtractor<Authorization, UserOrInternal>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, WorkersApiError>
where
    Hooks: WorkerWebhookService,
    Authorization: MacroAuthorizationService,
{
    let person = manager(&user.authorization.user)?;
    state.hooks.disable(id, person).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The webhook management routes, mounted at `/workers` beside
/// [`super::axum_router::workers_router`].
pub fn worker_webhooks_router<Hooks, Authorization, RouterState>(
    state: WorkerWebhooksRouterState<Hooks, Authorization>,
) -> Router<RouterState>
where
    Hooks: WorkerWebhookService,
    Authorization: MacroAuthorizationService,
    RouterState: Send + Sync + 'static,
{
    Router::new()
        .route(
            "/{id}/webhook",
            post(enable_webhook_handler::<Hooks, Authorization>)
                .get(get_webhook_handler::<Hooks, Authorization>)
                .delete(disable_webhook_handler::<Hooks, Authorization>),
        )
        .route(
            "/{id}/webhook/rotate",
            post(rotate_webhook_handler::<Hooks, Authorization>),
        )
        .with_state(state)
}

/// Router state for the public call route.
pub struct WorkerWebhookCallsState<Hooks> {
    hooks: Arc<Hooks>,
}

impl<Hooks> Clone for WorkerWebhookCallsState<Hooks> {
    fn clone(&self) -> Self {
        Self {
            hooks: self.hooks.clone(),
        }
    }
}

impl<Hooks> WorkerWebhookCallsState<Hooks> {
    /// Router state from the webhook service.
    pub fn new(hooks: Arc<Hooks>) -> Self {
        Self { hooks }
    }
}

/// A call the webhook took.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AcceptedWebhookCall {
    /// The run, started in the background; for a repeat, the run the
    /// original call started.
    pub run_id: Uuid,
    /// A repeat of a call already taken (same idempotency header, or the
    /// same body within ten minutes): nothing new started.
    pub duplicate: bool,
}

/// Why a call was not taken, as the sender sees it.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WebhookCallError {
    /// What went wrong, safe to show.
    pub message: String,
}

fn answer(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(WebhookCallError {
            message: message.to_owned(),
        }),
    )
        .into_response()
}

fn refusal_status(refusal: &WebhookRefusal) -> StatusCode {
    match refusal {
        WebhookRefusal::NotFound => StatusCode::NOT_FOUND,
        WebhookRefusal::Paused | WebhookRefusal::NotApproved | WebhookRefusal::Refused => {
            StatusCode::FORBIDDEN
        }
        WebhookRefusal::RateLimited => StatusCode::TOO_MANY_REQUESTS,
        WebhookRefusal::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        WebhookRefusal::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// The call's media type, lowercased and without parameters.
fn media_type(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::CONTENT_TYPE)?.to_str().ok()?;
    let media = value.split(';').next()?.trim().to_ascii_lowercase();
    WEBHOOK_CONTENT_TYPES
        .contains(&media.as_str())
        .then_some(media)
}

/// The request's headers for `input`: lowercase names, cookies dropped,
/// repeated headers joined with `, `, values that are not text dropped.
fn input_headers(headers: &HeaderMap) -> Map<String, Value> {
    let mut kept: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, value) in headers {
        if name == header::COOKIE {
            continue;
        }
        if let Ok(value) = value.to_str() {
            kept.entry(name.as_str().to_ascii_lowercase())
                .or_default()
                .push(value.to_owned());
        }
    }
    kept.into_iter()
        .map(|(name, values)| (name, Value::String(values.join(", "))))
        .collect()
}

/// The first idempotency header the call carried, if any.
fn header_key(headers: &HeaderMap) -> Option<String> {
    IDEMPOTENCY_HEADERS.iter().find_map(|name| {
        headers
            .get(*name)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    })
}

/// Call a worker's webhook: run the worker with this request as its
/// `input` ({method, headers, rawBody, body, receivedAt}). Answers 202 at
/// once; the run goes on in the background.
#[utoipa::path(post, tag = "workers", operation_id = "call_worker_webhook", path = "/workers/hooks/{token}",
    params(("token" = String, Path, description = "The webhook's secret token")),
    request_body(content = String, description = "JSON, a form or plain text, at most 256 KiB"),
    responses((status = 202, body = AcceptedWebhookCall),
        (status = 400, body = WebhookCallError, description = "The body is not UTF-8 text"),
        (status = 403, body = WebhookCallError, description = "Paused, or the version is not approved to run on its own"),
        (status = 404, body = WebhookCallError, description = "No such webhook"),
        (status = 413, body = WebhookCallError), (status = 415, body = WebhookCallError),
        (status = 429, body = WebhookCallError), (status = 500, body = WebhookCallError)))]
pub async fn call_webhook_handler<Hooks>(
    State(state): State<WorkerWebhookCallsState<Hooks>>,
    Path(token): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Response
where
    Hooks: WorkerWebhookService,
{
    let started = Instant::now();
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok());
    // Logged fields: ids, status, size, content type and time, never the
    // token, header values or body.
    let log = |status: StatusCode, size: usize, media: Option<&str>, call: Option<(Uuid, Uuid)>| {
        tracing::info!(
            worker_id = call.map(|(worker, _)| tracing::field::display(worker)),
            webhook_id = call.map(|(_, webhook)| tracing::field::display(webhook)),
            status = status.as_u16(),
            size,
            content_type = media,
            duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "worker webhook call"
        );
    };
    if declared.is_some_and(|bytes| bytes > MAX_WEBHOOK_BODY_BYTES) {
        log(
            StatusCode::PAYLOAD_TOO_LARGE,
            declared.unwrap_or(0),
            None,
            None,
        );
        return answer(
            StatusCode::PAYLOAD_TOO_LARGE,
            "the body is larger than 256 KiB",
        );
    }
    let Some(media) = media_type(&headers) else {
        log(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            declared.unwrap_or(0),
            None,
            None,
        );
        return answer(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "send application/json, application/x-www-form-urlencoded or text/plain",
        );
    };
    // The token is looked up before the body is read, so an unknown one
    // costs no buffering or decoding.
    if let Err(refusal) = state.hooks.knows(&token).await {
        let status = refusal_status(&refusal);
        if let WebhookRefusal::Internal(report) = &refusal {
            tracing::error!(error = ?report, "worker webhook token lookup failed");
        }
        log(status, declared.unwrap_or(0), Some(&media), None);
        let message = match refusal {
            WebhookRefusal::Internal(_) => "internal server error".to_owned(),
            other => other.to_string(),
        };
        return answer(status, &message);
    }
    // Reading stops as soon as the body passes the cap.
    let Ok(bytes) = axum::body::to_bytes(body, MAX_WEBHOOK_BODY_BYTES).await else {
        log(
            StatusCode::PAYLOAD_TOO_LARGE,
            declared.unwrap_or(0),
            Some(&media),
            None,
        );
        return answer(
            StatusCode::PAYLOAD_TOO_LARGE,
            "the body is larger than 256 KiB",
        );
    };
    let size = bytes.len();
    let Ok(raw) = String::from_utf8(bytes.to_vec()) else {
        log(StatusCode::BAD_REQUEST, size, Some(&media), None);
        return answer(StatusCode::BAD_REQUEST, "the body is not UTF-8 text");
    };
    let incoming = IncomingCall {
        content_type: media.clone(),
        raw_body: raw,
        headers: Value::Object(input_headers(&headers)),
        header_key: header_key(&headers),
    };
    let accepted = match state.hooks.accept(&token, incoming).await {
        Ok(accepted) => accepted,
        Err(refusal) => {
            let status = refusal_status(&refusal);
            if let WebhookRefusal::Internal(report) = &refusal {
                tracing::error!(error = ?report, "worker webhook call failed");
            }
            log(status, size, Some(&media), None);
            let message = match refusal {
                WebhookRefusal::Internal(_) => "internal server error".to_owned(),
                other => other.to_string(),
            };
            return answer(status, &message);
        }
    };
    let call = (accepted.worker_id, accepted.webhook_id);
    // A repeat answers the original call's run and starts nothing.
    if accepted.duplicate {
        log(StatusCode::ACCEPTED, size, Some(&media), Some(call));
        return (
            StatusCode::ACCEPTED,
            Json(AcceptedWebhookCall {
                run_id: accepted.run_id,
                duplicate: true,
            }),
        )
            .into_response();
    }
    let run_id = accepted.run_id;
    let hooks = state.hooks.clone();
    let background = tracing::info_span!(
        "workers.webhook_start",
        worker_id = %accepted.worker_id,
        webhook_id = %accepted.webhook_id,
        run_id = %run_id,
    );
    // The run is already queued in the database, so this only starts it
    // sooner: if this host stops first, the queue's pump starts it.
    let delivery = accepted.delivery_id;
    tokio::spawn(
        async move {
            match hooks.take(delivery).await {
                Ok(Some(leased)) => {
                    if let Err(error) = hooks.run(leased).await {
                        tracing::warn!(error = ?error, "worker webhook run failed");
                    }
                }
                Ok(None) => {}
                Err(error) => tracing::warn!(error = ?error, "worker webhook run not taken"),
            }
        }
        .instrument(background),
    );
    log(StatusCode::ACCEPTED, size, Some(&media), Some(call));
    (
        StatusCode::ACCEPTED,
        Json(AcceptedWebhookCall {
            run_id,
            duplicate: false,
        }),
    )
        .into_response()
}

/// The public call route, `POST /workers/hooks/{token}` once nested at
/// `/workers`. The `{token}` name keeps the token out of request traces.
pub fn worker_webhook_calls_router<Hooks, RouterState>(
    state: WorkerWebhookCallsState<Hooks>,
) -> Router<RouterState>
where
    Hooks: WorkerWebhookService,
    RouterState: Send + Sync + 'static,
{
    Router::new()
        .route(WEBHOOK_CALL_PATH, post(call_webhook_handler::<Hooks>))
        .with_state(state)
}

/// The webhook endpoints, for the host's OpenAPI document.
#[derive(OpenApi)]
#[openapi(paths(
    get_webhook_handler,
    enable_webhook_handler,
    rotate_webhook_handler,
    disable_webhook_handler,
    call_webhook_handler,
))]
pub struct WorkerWebhooksApi;
