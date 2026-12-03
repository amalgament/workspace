use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
};
use axum_extra::extract::Cached;
use macro_authorization::{
    MacroAuthorizationExtractor, MacroAuthorizationService, MacroAuthorizationState, UserOrInternal,
};
use model_error_response::ErrorResponse;
use thiserror::Error;

use crate::domain::{models::EmailErr, ports::EmailService};

use super::{
    api_types::{SendMessageRequest, SendMessageResponse},
    axum_impls::{EmailLinkExtractor, MultiEmailLinkExtractor},
    previews_router::EmailRouterState,
};

/// Create the send router with a `POST /` handler.
pub fn send_router<S, T, Auth>() -> Router<S>
where
    S: Send + Sync + Clone + 'static,
    T: EmailService,
    Auth: MacroAuthorizationService,
    EmailRouterState<T>: axum::extract::FromRef<S>,
    MacroAuthorizationState<Auth>: axum::extract::FromRef<S>,
{
    Router::new().route("/", post(send_message_handler::<T, Auth>))
}

#[cfg(test)]
mod test;

/// Why a program may not send this way: a person has to approve an email
/// before it leaves (owner decision, 2026-11-25), as with the `SendEmail`
/// tool.
pub const PROGRAM_SEND_REFUSAL: &str = "A program cannot send email here: the person has to approve it first. In an agent session, present it with execution.reviews.create({kind: 'email', ...}) and return the review's reference, or call macro.email.sendConfirmed, which shows the person a card for this exact email and sends once they approve it. A routine's step calls macro.email.sendConfirmed too: with nobody present, the email waits for the person's approval in their workspace inbox and goes out, once, the moment they approve it.";

/// Refuse a send or schedule from anything but a person in their own
/// session or the platform acting for them: an agent's code, a routine's
/// step, a session's code, an API key or token. `allowed` is
/// [`macro_authorization::UserOrInternalAuthorization::may_reach_outside`].
/// A person in the app sends from the composer, which is their
/// confirmation. A quoted confirmation in the request is model-written text
/// and never admits one.
pub fn refuse_program_send(allowed: bool) -> Result<(), SendMessageError> {
    if !allowed {
        return Err(SendMessageError::ConfirmationRequired);
    }
    Ok(())
}

/// Errors from the send message handler.
#[derive(Debug, Error)]
pub enum SendMessageError {
    /// Validation error (bad request).
    #[error("{0}")]
    Validation(String),
    /// Not found.
    #[error("{0}")]
    NotFound(String),
    /// An agent's program asked to send without the user seeing the email.
    #[error("{PROGRAM_SEND_REFUSAL}")]
    ConfirmationRequired,
    /// Internal error.
    #[error("Internal error")]
    Internal(EmailErr),
}

impl IntoResponse for SendMessageError {
    fn into_response(self) -> axum::response::Response {
        if matches!(self, SendMessageError::Internal(_)) {
            tracing::error!(error=?self, "send message error");
        }

        let status = match &self {
            SendMessageError::Validation(_) => StatusCode::BAD_REQUEST,
            SendMessageError::NotFound(_) => StatusCode::NOT_FOUND,
            SendMessageError::ConfirmationRequired => StatusCode::FORBIDDEN,
            SendMessageError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };

        let message = self.to_string();
        (
            status,
            Json(ErrorResponse {
                message: message.into(),
            }),
        )
            .into_response()
    }
}

impl From<EmailErr> for SendMessageError {
    fn from(err: EmailErr) -> Self {
        match &err {
            EmailErr::MessageNotFound(_) => SendMessageError::NotFound(err.to_string()),
            EmailErr::DraftGenerationConflict(_)
            | EmailErr::MessageAlreadySent(_)
            | EmailErr::InvalidDraft(_)
            | EmailErr::MessageDeliveryConflict(_)
            | EmailErr::CannotReplyToDraft
            | EmailErr::Base64DecodeError(_)
            | EmailErr::Utf8Error(_)
            | EmailErr::InvalidSender
            | EmailErr::UnverifiedSendingAlias { .. }
            | EmailErr::SendAsPermissionRequired => SendMessageError::Validation(err.to_string()),
            _ => SendMessageError::Internal(err),
        }
    }
}

/// Send a message.
#[utoipa::path(
    post,
    tag = "Messages",
    path = "/email/messages",
    operation_id = "send_message",
    request_body = SendMessageRequest,
    responses(
        (status = 201, body = SendMessageResponse),
        (status = 400, body = ErrorResponse),
        (status = 403, body = ErrorResponse, description = "A program asked to send; it must go through a review or a confirmed send the person approves"),
        (status = 404, body = ErrorResponse),
        (status = 500, body = ErrorResponse),
    )
)]
#[tracing::instrument(
    err,
    skip(state, headers, link, accessible_inboxes, authorization, body)
)]
pub async fn send_message_handler<T: EmailService, Auth: MacroAuthorizationService>(
    State(state): State<EmailRouterState<T>>,
    Cached(EmailLinkExtractor(link, _)): Cached<EmailLinkExtractor<T, Auth>>,
    Cached(MultiEmailLinkExtractor(accessible_inboxes, _)): Cached<
        MultiEmailLinkExtractor<T, Auth>,
    >,
    Cached(authorization): Cached<MacroAuthorizationExtractor<Auth, UserOrInternal>>,
    headers: HeaderMap,
    Json(body): Json<SendMessageRequest>,
) -> Result<impl IntoResponse, SendMessageError> {
    refuse_program_send(authorization.authorization.may_reach_outside(&headers))?;
    let mut input = body.into_domain()?;
    // Attribute the send to the authenticated caller, who is not necessarily
    // the link owner (delegated inboxes).
    input.actor = Some(authorization.authorization.user.macro_user_id.clone());
    let created = state
        .inner
        .send_message(&link, &accessible_inboxes, input)
        .await?;

    Ok((
        StatusCode::CREATED,
        Json(SendMessageResponse {
            message: created.into(),
        }),
    ))
}
