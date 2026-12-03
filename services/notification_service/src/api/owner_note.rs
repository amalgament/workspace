//! A note a routine leaves its owner in their inbox (`macro.notifications.send`
//! in the routine SDK): an `agent_message` to the caller and no one else,
//! whose link, when it has one, stays inside the workspace. A routine reads
//! outside content (email, webhooks), so a note that could reach someone
//! else, or send its reader off-site, would be a phishing channel.

use std::collections::HashSet;
use std::sync::Arc;

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use macro_authorization::{MacroAuthorizationExtractor, UserOrInternal};
use macro_user_id::user_id::MacroUserIdStr;
use model::response::{EmptyResponse, ErrorResponse};
use model_notifications::AgentMessageMetadata;
use notification::domain::{
    models::SendNotificationRequestBuilder, service::NotificationIngress,
};
use serde::Deserialize;
use utoipa::ToSchema;

use crate::api::context::{ApiContext, AuthorizationService};

#[cfg(test)]
mod test;

/// The longest link a note keeps.
const MAX_LINK_CHARS: usize = 2000;

/// A note for the caller's own inbox.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnerNoteRequest {
    /// The note, at most 2000 characters (the rest is cut).
    pub text: String,
    /// Where opening it goes: a path in the workspace, such as
    /// `/app/crm/pipelines/...`, or a link on the workspace's own address.
    #[serde(default)]
    pub link: Option<String>,
    /// Who it is for. Only the caller: anyone else is refused. Omit it.
    #[serde(default)]
    pub recipient: Option<String>,
}

/// Why a note was not sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OwnerNoteRefusal {
    #[error("a note needs text")]
    Empty,
    #[error("a note goes only to you, its routine's owner, never anyone else")]
    NotTheOwner,
    #[error(
        "a note's link must stay inside the workspace: a path such as /app/... or a link on the workspace's own address"
    )]
    OutsideLink,
}

/// `link` as a note may carry it: a path in the workspace (not `//host`),
/// or an http(s) link whose origin is the workspace's.
fn workspace_link(link: &str, workspace_origin: &str) -> Result<String, OwnerNoteRefusal> {
    let link = link.trim();
    if link.is_empty()
        || link.chars().count() > MAX_LINK_CHARS
        || link.chars().any(|c| c.is_control() || c == '\\')
    {
        return Err(OwnerNoteRefusal::OutsideLink);
    }
    if link.starts_with('/') {
        return if link.starts_with("//") {
            Err(OwnerNoteRefusal::OutsideLink)
        } else {
            Ok(link.to_owned())
        };
    }
    let (Ok(parsed), Ok(workspace)) = (url::Url::parse(link), url::Url::parse(workspace_origin))
    else {
        return Err(OwnerNoteRefusal::OutsideLink);
    };
    let web = matches!(parsed.scheme(), "http" | "https");
    if web && parsed.origin() == workspace.origin() && parsed.username().is_empty() {
        Ok(parsed.to_string())
    } else {
        Err(OwnerNoteRefusal::OutsideLink)
    }
}

/// The inbox note for `owner`, or why there is none.
fn owner_note(
    owner: &MacroUserIdStr<'static>,
    from_routine: bool,
    request: &OwnerNoteRequest,
    workspace_origin: &str,
) -> Result<AgentMessageMetadata, OwnerNoteRefusal> {
    if let Some(recipient) = &request.recipient
        && !recipient.trim().eq_ignore_ascii_case(owner.as_ref())
    {
        return Err(OwnerNoteRefusal::NotTheOwner);
    }
    if request.text.trim().is_empty() {
        return Err(OwnerNoteRefusal::Empty);
    }
    let link = request
        .link
        .as_deref()
        .map(|link| workspace_link(link, workspace_origin))
        .transpose()?;
    let from = if from_routine {
        "Your routine"
    } else {
        "Your agent"
    };
    Ok(AgentMessageMetadata::new(
        request.text.trim(),
        link,
        Some(from.to_owned()),
    ))
}

/// Why sending failed: refused, or the inbox could not take it.
#[derive(Debug, thiserror::Error)]
pub enum OwnerNoteError {
    #[error(transparent)]
    Refused(#[from] OwnerNoteRefusal),
    #[error("the note could not be delivered")]
    Delivery,
}

/// Leave `owner` the note; nothing reaches anyone else.
pub async fn send_owner_note<I: NotificationIngress>(
    ingress: &I,
    owner: &MacroUserIdStr<'static>,
    from_routine: bool,
    request: &OwnerNoteRequest,
    workspace_origin: &str,
) -> Result<(), OwnerNoteError> {
    let note = owner_note(owner, from_routine, request, workspace_origin)?;
    let request = SendNotificationRequestBuilder {
        notification_entity: model_entity::EntityType::User.with_entity_string(owner.to_string()),
        secondary_notification_entity: None,
        notification: note,
        sender_id: None,
        recipient_ids: HashSet::from([owner.clone()]),
    }
    .into_request()
    .with_conn_gateway();
    ingress
        .send_notification(request)
        .await
        .map(|_| ())
        .map_err(|error| {
            tracing::warn!(?error, "could not send an owner note");
            OwnerNoteError::Delivery
        })
}

/// What the owner-note route sends through.
pub type OwnerNoteIngress = notification::domain::service::SqsNotificationIngress<
    notification::outbound::queue::SqsQueue,
>;

/// The inbox a note goes to, and the workspace's address its links stay on.
#[derive(Clone)]
pub struct OwnerNotes {
    pub ingress: Arc<OwnerNoteIngress>,
    pub workspace_origin: String,
}

pub fn router() -> Router<ApiContext> {
    Router::new().route("/", post(handler))
}

/// Leave yourself a note in your inbox, as a routine telling its owner
/// something. Refused for any other recipient and any link outside the
/// workspace.
#[utoipa::path(
    post,
    operation_id = "send_owner_note",
    path = "/v1/owner_notes",
    request_body = OwnerNoteRequest,
    responses(
        (status = 200, body = EmptyResponse),
        (status = 400, body = ErrorResponse),
        (status = 401, body = ErrorResponse),
        (status = 403, body = ErrorResponse),
        (status = 500, body = ErrorResponse),
    )
)]
#[tracing::instrument(skip_all)]
pub async fn handler(
    State(ctx): State<ApiContext>,
    user: MacroAuthorizationExtractor<AuthorizationService, UserOrInternal>,
    Json(request): Json<OwnerNoteRequest>,
) -> Result<Response, Response> {
    let caller = &user.authorization.user;
    let refuse = |status: StatusCode, message: String| {
        (status, Json(ErrorResponse { message: message.into() })).into_response()
    };
    send_owner_note(
        ctx.owner_notes.ingress.as_ref(),
        &caller.macro_user_id,
        caller.routine_id.is_some(),
        &request,
        &ctx.owner_notes.workspace_origin,
    )
    .await
    .map_err(|error| match error {
        OwnerNoteError::Refused(OwnerNoteRefusal::NotTheOwner) => {
            refuse(StatusCode::FORBIDDEN, error.to_string())
        }
        OwnerNoteError::Refused(_) => refuse(StatusCode::BAD_REQUEST, error.to_string()),
        OwnerNoteError::Delivery => refuse(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    })?;
    Ok((StatusCode::OK, Json(EmptyResponse {})).into_response())
}
