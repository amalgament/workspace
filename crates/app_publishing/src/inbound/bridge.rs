//! The signed bridge the published-apps runtime calls:
//! `POST /published-apps/v1/bridge`. The runtime is the only caller; it
//! proves itself with an HMAC over the timestamp and the raw body, and the
//! action travels inside the signed body. Visitors never reach this route
//! directly with any power the runtime does not have.

#[cfg(test)]
mod test;

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use webhook_signature::{SIGNATURE_HEADER, TIMESTAMP_HEADER};

use crate::domain::models::{PublishingError, VisitorContext, VisitorInput, VisitorRow};
use crate::domain::ports::PublishingService;

/// How far the runtime's clock may be from ours, in seconds.
pub const MAX_SKEW_SECONDS: i64 = 60;
/// Largest body the bridge reads.
pub const MAX_BODY_BYTES: usize = 64 * 1024;
/// Longest address string accepted.
const MAX_IP_CHARS: usize = 64;

/// State for the bridge: the service and the shared secret.
pub struct BridgeState<Service> {
    service: Arc<Service>,
    secret: Arc<str>,
}

impl<Service> Clone for BridgeState<Service> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            secret: self.secret.clone(),
        }
    }
}

impl<Service> BridgeState<Service> {
    /// State over the service and the secret the runtime signs with. An
    /// empty secret refuses every call.
    pub fn new(service: Arc<Service>, secret: &str) -> Self {
        Self {
            service,
            secret: Arc::from(secret),
        }
    }
}

/// What the runtime asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// The page.
    Page,
    /// A named query.
    Query,
    /// A new row.
    AddRow,
    /// One of the app's named actions; only a row add the publication
    /// allows runs, anything else answers `not_available`.
    RunAction,
    /// Which publication serves an address, and the page's title.
    Site,
    /// Send a sign-in code.
    InviteStart,
    /// Trade a code for a session.
    InviteVerify,
    /// Who the visitor is, for `workspace.me()`: always no one, since a
    /// visitor is never a workspace person and public apps have no sign-in.
    Me,
}

/// The signed body.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeBody {
    /// What to do.
    pub action: Action,
    /// The link name; empty for a `site` call at a hostname's root.
    #[serde(default)]
    pub slug: String,
    /// The hostname the visitor opened.
    pub host: String,
    /// The visitor's address.
    pub ip: String,
    /// The visitor's sign-in token.
    #[serde(default)]
    pub visitor: Option<String>,
    /// A query name.
    #[serde(default)]
    pub name: Option<String>,
    /// A site page's path, for `site`.
    #[serde(default)]
    pub path: Option<String>,
    /// A row's database.
    #[serde(default)]
    pub database_id: Option<Uuid>,
    /// A row's table.
    #[serde(default)]
    pub table_id: Option<Uuid>,
    /// A row's cells.
    #[serde(default, deserialize_with = "models_databases::cell_writes")]
    pub cells: Vec<models_databases::CellWrite>,
    /// An action's input, keyed by its input names.
    #[serde(default)]
    pub input: serde_json::Map<String, serde_json::Value>,
    /// A sign-in address.
    #[serde(default)]
    pub email: Option<String>,
    /// A sign-in code.
    #[serde(default)]
    pub code: Option<String>,
    /// Whether the runtime checked a Turnstile challenge for this call.
    #[serde(default)]
    pub turnstile: bool,
}

/// A closed set of bridge failure codes, as the runtime relays them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgeErrorCode {
    /// The request is malformed.
    Invalid,
    /// An invite app needs a signed-in visitor.
    SignIn,
    /// Not allowed.
    Refused,
    /// Visitors can't use this part of the app; the runtime hands the page
    /// an Error whose `code` is `not_available`.
    NotAvailable,
    /// No live publication at that link.
    NotPublished,
    /// Too many calls.
    SlowDown,
    /// Something failed.
    Failed,
}

/// A bridge failure: the code and a message safe to show a visitor.
#[derive(Debug, Serialize)]
pub struct BridgeError {
    /// What went wrong.
    pub error: BridgeErrorCode,
    /// A message safe to show.
    pub message: String,
}

fn answer(status: StatusCode, error: BridgeErrorCode, message: &str) -> Response {
    (
        status,
        Json(BridgeError {
            error,
            message: message.to_owned(),
        }),
    )
        .into_response()
}

/// A domain failure as the bridge answers it.
pub fn bridge_failure(error: PublishingError) -> Response {
    let (status, code) = match &error {
        PublishingError::Invalid(_) | PublishingError::Policy(_) => {
            (StatusCode::BAD_REQUEST, BridgeErrorCode::Invalid)
        }
        PublishingError::SignIn => (StatusCode::UNAUTHORIZED, BridgeErrorCode::SignIn),
        PublishingError::Forbidden
        | PublishingError::NotApproved
        | PublishingError::Refused(_)
        | PublishingError::Data(_) => {
            (StatusCode::FORBIDDEN, BridgeErrorCode::Refused)
        }
        PublishingError::Disabled
        | PublishingError::NotFound
        | PublishingError::NoDomain
        | PublishingError::NotPublished => (StatusCode::NOT_FOUND, BridgeErrorCode::NotPublished),
        PublishingError::NotAvailable => (StatusCode::FORBIDDEN, BridgeErrorCode::NotAvailable),
        PublishingError::SlowDown => (StatusCode::TOO_MANY_REQUESTS, BridgeErrorCode::SlowDown),
        PublishingError::Internal(_) => {
            tracing::error!(error = ?error, "published app call failed");
            return answer(
                StatusCode::BAD_GATEWAY,
                BridgeErrorCode::Failed,
                "Something went wrong. Try again.",
            );
        }
    };
    let message = match &error {
        PublishingError::Disabled | PublishingError::NotFound | PublishingError::NoDomain => {
            PublishingError::NotPublished.to_string()
        }
        other => other.to_string(),
    };
    answer(status, code, &message)
}

/// Whether the headers carry a fresh, valid signature of `body`.
pub fn signed(secret: &str, headers: &HeaderMap, body: &[u8], now_seconds: i64) -> bool {
    let (Some(timestamp), Some(signature)) = (
        headers.get(TIMESTAMP_HEADER).and_then(|v| v.to_str().ok()),
        headers.get(SIGNATURE_HEADER).and_then(|v| v.to_str().ok()),
    ) else {
        return false;
    };
    let Ok(at) = timestamp.parse::<i64>() else {
        return false;
    };
    if (now_seconds - at).abs() > MAX_SKEW_SECONDS {
        return false;
    }
    webhook_signature::verify(secret, timestamp, body, signature)
}

fn missing(field: &str) -> Response {
    answer(
        StatusCode::BAD_REQUEST,
        BridgeErrorCode::Invalid,
        &format!("{field} is missing"),
    )
}

fn to_json<T: Serialize>(result: Result<T, PublishingError>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => bridge_failure(error),
    }
}

/// The one bridge route.
pub async fn bridge_handler<Service: PublishingService>(
    State(state): State<BridgeState<Service>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if body.len() > MAX_BODY_BYTES {
        return answer(
            StatusCode::PAYLOAD_TOO_LARGE,
            BridgeErrorCode::Invalid,
            "That request is too large.",
        );
    }
    if !signed(
        &state.secret,
        &headers,
        &body,
        chrono::Utc::now().timestamp(),
    ) {
        return answer(
            StatusCode::UNAUTHORIZED,
            BridgeErrorCode::Refused,
            "Not signed.",
        );
    }
    let request: BridgeBody = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(_) => {
            return answer(
                StatusCode::BAD_REQUEST,
                BridgeErrorCode::Invalid,
                "That request is not valid.",
            );
        }
    };
    if request.ip.is_empty() || request.ip.len() > MAX_IP_CHARS {
        return missing("ip");
    }
    let context = VisitorContext {
        host: request.host.clone(),
        ip: request.ip.clone(),
        visitor: request.visitor.clone(),
    };
    let service = &state.service;
    let slug = request.slug.as_str();
    match request.action {
        Action::Page => to_json(service.page(slug, &context).await),
        // The page must still be live; its visitor is no one we know.
        Action::Me => to_json(
            service
                .page(slug, &context)
                .await
                .map(|_| serde_json::json!({ "me": null })),
        ),
        Action::Query => {
            let Some(name) = request.name.as_deref() else {
                return missing("name");
            };
            to_json(
                service
                    .query(slug, &context, name)
                    .await
                    .map(|value| serde_json::json!({ "value": value })),
            )
        }
        Action::AddRow => {
            let (Some(database_id), Some(table_id)) = (request.database_id, request.table_id)
            else {
                return missing("databaseId and tableId");
            };
            let row = VisitorRow {
                database_id,
                table_id,
                cells: request.cells,
                turnstile: request.turnstile,
            };
            to_json(
                service
                    .add_row(slug, &context, row)
                    .await
                    .map(|row_id| serde_json::json!({ "rowId": row_id })),
            )
        }
        Action::RunAction => {
            let Some(name) = request.name.as_deref() else {
                return missing("name");
            };
            let input = VisitorInput {
                values: request.input,
                turnstile: request.turnstile,
            };
            to_json(
                service
                    .run_action(slug, &context, name, input)
                    .await
                    .map(|row_id| serde_json::json!({ "action": name, "rowId": row_id })),
            )
        }
        // A site address before any page runs: the slug is optional here, so
        // an empty one means the hostname's root.
        Action::Site => {
            let Some(path) = request.path.as_deref() else {
                return missing("path");
            };
            let slug = Some(slug).filter(|slug| !slug.is_empty());
            to_json(service.site(&context.host, slug, path).await)
        }
        Action::InviteStart => {
            let Some(email) = request.email.as_deref() else {
                return missing("email");
            };
            to_json(
                service
                    .start_sign_in(slug, &context, email, request.turnstile)
                    .await
                    .map(|()| serde_json::json!({ "sent": true })),
            )
        }
        Action::InviteVerify => {
            let (Some(email), Some(code)) = (request.email.as_deref(), request.code.as_deref())
            else {
                return missing("email and code");
            };
            to_json(service.finish_sign_in(slug, &context, email, code).await)
        }
    }
}

/// Build the bridge router, mounted at `/published-apps/v1`.
pub fn bridge_router<Service, RouterState>(state: BridgeState<Service>) -> Router<RouterState>
where
    Service: PublishingService,
    RouterState: Send + Sync + 'static,
{
    Router::new()
        .route("/bridge", post(bridge_handler::<Service>))
        .with_state(state)
}
