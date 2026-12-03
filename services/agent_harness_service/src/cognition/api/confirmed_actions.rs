//! HTTP adapters for the actions a user approves in conversation: sending an
//! email and creating a calendar event.
//!
//! Each runs its confirmed tool (`SendConfirmedEmail`,
//! `CreateConfirmedCalendarEvent`) as it is, so an agent's program does what
//! the tool does - a Markdown email body, a chosen inbox, a reply in its
//! thread, Macro documents as attachments; an event with guests, a
//! conference or a Macro call - behind the same quoted confirmation. The
//! email and calendar services refuse a program's direct send or create, so
//! these and a review (`execution.reviews.create`) are the only ways a
//! program gets an email out or an event onto a calendar.
//!
//! The quoted confirmation authorizes nothing (owner decision, 2026-11-25):
//! it is text the model wrote. A program in an agent session gets a card for
//! the exact call, and its rerun runs only once the person whose account
//! sends it clicked Approve (`crate::confirmed_approvals`). A program with no
//! session behind it (a routine's step, code a connected client ran) has no
//! card to show, so its call is held for the person's approval in the
//! workspace (`crate::outward_holds`) and sent the moment they approve it. A
//! person calling the route themselves, with no program behind them, is
//! their own approval.

use super::context::{ApiContext, DcsAuthorizationService};
use ai_toolset::{AsyncTool, RequestContext, ServiceContext};
use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use calendar_events::inbound::toolset::{CreateConfirmedCalendarEvent, ToolCalendarEvent};
use email::inbound::toolset::{SendConfirmedEmail, SendEmailResponse};
use macro_authorization::{MacroAuthorizationExtractor, UserOrInternal, is_program_run};
use model::response::GenericErrorResponse;
use serde::de::DeserializeOwned;

#[cfg(test)]
mod test;

/// An action that did not happen, with the reason the caller can act on.
#[derive(Debug)]
pub struct ConfirmedActionError {
    status: StatusCode,
    message: String,
}

impl IntoResponse for ConfirmedActionError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(GenericErrorResponse {
                error: true,
                message: self.message,
            }),
        )
            .into_response()
    }
}

/// Told to a program that has no session behind it.
/// Only when no holds are installed.
pub const NOBODY_TO_APPROVE: &str = "Nothing was sent: this program runs with no person present (a routine's step, or code outside an agent session), and the person's approval could not be asked for here. Try again shortly.";

/// Whether the call may run: the person approved this exact call on its
/// card (a session's program), or is making it themselves (no program).
async fn approved(
    approvals: Option<&std::sync::Arc<dyn crate::confirmed_approvals::ConfirmedActionApprovals>>,
    session: Option<uuid::Uuid>,
    program: bool,
    user: &macro_user_id::user_id::MacroUserIdStr<'static>,
    name: &str,
    arguments: &serde_json::Value,
) -> Result<(), ConfirmedActionError> {
    let Some(session) = session else {
        if program {
            return held(crate::outward_holds::installed(), user, name, arguments).await;
        }
        return Ok(());
    };
    let unavailable = |message: String| ConfirmedActionError {
        status: StatusCode::SERVICE_UNAVAILABLE,
        message,
    };
    let approvals =
        approvals.ok_or_else(|| unavailable(crate::confirmed_approvals::UNAVAILABLE.to_owned()))?;
    match approvals
        .ask(
            agent_session::domain::model::AgentSessionId::new_from_uuid(session),
            user,
            name,
            crate::confirmed_approvals::approval_arguments(arguments),
        )
        .await
    {
        Ok(None) => Ok(()),
        // Waiting for the card, declined, or the turn ended: the program
        // reads why, and nothing ran.
        Ok(Some(message)) => Err(ConfirmedActionError {
            status: StatusCode::CONFLICT,
            message,
        }),
        Err(message) => Err(unavailable(message)),
    }
}

/// A program with nobody present (a routine's step, code outside an agent
/// session): hold the call for the sending person's approval in the
/// workspace (`crate::outward_holds`). It runs once, the moment they approve
/// it, so this call never runs it itself, except when they approved the
/// identical call already and it was not claimed yet.
async fn held(
    holds: Option<&std::sync::Arc<dyn crate::outward_holds::OutwardHolds>>,
    user: &macro_user_id::user_id::MacroUserIdStr<'static>,
    name: &str,
    arguments: &serde_json::Value,
) -> Result<(), ConfirmedActionError> {
    use crate::outward_holds::{OutwardAdmission, OutwardAsk};
    let Some(holds) = holds else {
        return Err(ConfirmedActionError {
            status: StatusCode::FORBIDDEN,
            message: NOBODY_TO_APPROVE.to_owned(),
        });
    };
    let arguments = crate::confirmed_approvals::approval_arguments(arguments);
    let admission = holds
        .admit(OutwardAsk {
            user,
            tool: name,
            arguments: &arguments,
            summary: summary(name, &arguments),
            requester: HELD_REQUESTER.to_owned(),
            session: None,
        })
        .await;
    match admission {
        OutwardAdmission::Run => Ok(()),
        // As a session's card that waits: the program reads why, and the
        // routine's run records it.
        OutwardAdmission::Waiting(message) => Err(ConfirmedActionError {
            status: StatusCode::CONFLICT,
            message,
        }),
        OutwardAdmission::Declined(message) => Err(ConfirmedActionError {
            status: StatusCode::CONFLICT,
            message,
        }),
        OutwardAdmission::Unavailable(message) => Err(ConfirmedActionError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message,
        }),
    }
}

/// Who the inbox note says asks.
const HELD_REQUESTER: &str = "Your routine";

/// One line for the approval page and inbox note: who it reaches and about
/// what. The page shows the full arguments too.
fn summary(name: &str, arguments: &serde_json::Value) -> String {
    let addresses = |key: &str| -> Vec<String> {
        arguments
            .get(key)
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                entry
                    .get("email")
                    .and_then(serde_json::Value::as_str)
                    .or_else(|| entry.as_str())
                    .map(str::to_owned)
            })
            .collect()
    };
    let text = |key: &str| {
        arguments
            .get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    if name == SEND_CONFIRMED_EMAIL {
        let mut to = addresses("to");
        to.extend(addresses("cc"));
        to.extend(addresses("bcc"));
        let to = if to.is_empty() {
            "its recipients".to_owned()
        } else {
            to.join(", ")
        };
        format!("Send an email to {to}, \"{}\"", text("subject"))
    } else {
        let guests = addresses("attendees");
        let guests = if guests.is_empty() {
            String::new()
        } else {
            format!(" with {}", guests.join(", "))
        };
        format!("Create the event \"{}\"{guests}", text("title"))
    }
}

use crate::outward_holds::{CREATE_CONFIRMED_CALENDAR_EVENT, SEND_CONFIRMED_EMAIL};

/// Decode a confirmed tool's arguments and run it as the caller, once the
/// person approved it ([`approved`]). The tool itself refuses a call nobody
/// approved and a blank confirmation.
///
/// Amalgament: `name` is the tool's registered name. The call is an outside
/// action, so it goes through the process's meter exactly as the toolset
/// dispatch would send it (`ai_toolset::outside`): admitted before it runs,
/// charged only when it succeeds.
async fn run_confirmed<Tool, Context>(
    context: Context,
    user: &MacroAuthorizationExtractor<DcsAuthorizationService, UserOrInternal>,
    headers: &HeaderMap,
    body: &[u8],
    name: &str,
) -> Result<Json<Tool::Output>, ConfirmedActionError>
where
    Tool: AsyncTool<Context> + DeserializeOwned,
    Context: Send + Sync + 'static,
{
    let invalid = |error: serde_json::Error| ConfirmedActionError {
        status: StatusCode::BAD_REQUEST,
        message: format!("Invalid arguments: {error}"),
    };
    // The tool runs from the same value the meter classifies, so the two
    // cannot read the body differently.
    let arguments: serde_json::Value = serde_json::from_slice(body).map_err(invalid)?;
    let tool: Tool = serde_json::from_value(arguments.clone()).map_err(invalid)?;
    let user_id = user.authorization.user.macro_user_id.clone();
    approved(
        crate::confirmed_approvals::installed(),
        agent_correlation::context::current_session(),
        is_program_run(user.authorization.user.attribution(), headers),
        &user_id,
        name,
        &arguments,
    )
    .await?;
    run_metered(
        ai_toolset::outside::meter(),
        &tool,
        &arguments,
        context,
        user.authorization.user.macro_user_id.clone(),
        name,
    )
    .await
}

/// Run a decoded confirmed tool through `meter`. Inside an agent session
/// (a program's call, by its validated invocation) the session's record says
/// whether a person is behind it; outside one, a person made the request.
async fn run_metered<Tool, Context>(
    meter: Option<&std::sync::Arc<dyn ai_toolset::outside::OutsideActionMeter>>,
    tool: &Tool,
    arguments: &serde_json::Value,
    context: Context,
    user_id: macro_user_id::user_id::MacroUserIdStr<'static>,
    name: &str,
) -> Result<Json<Tool::Output>, ConfirmedActionError>
where
    Tool: AsyncTool<Context>,
    Context: Send + Sync + 'static,
{
    let session = agent_correlation::context::current_session().map(|id| id.to_string());
    let origin = match session.as_deref() {
        Some(session) => ai_toolset::outside::CallOrigin::Session(session),
        None => ai_toolset::outside::CallOrigin::Person,
    };
    ai_toolset::outside::metered_outside(
        meter,
        &user_id,
        origin,
        name,
        arguments,
        // Reached only once `approved` said the person approved it.
        tool.call(
            ServiceContext(context),
            RequestContext::new(user_id.clone()).with_person_approved(true),
        ),
    )
    .await
    .map(Json)
    .map_err(|error| {
        tracing::warn!(error = ?error.internal_error, "confirmed action did not run");
        ConfirmedActionError {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            message: error.description,
        }
    })
}

#[utoipa::path(post, path = "/email/send-confirmed", operation_id = "send_confirmed_email",
    request_body(content = Object, description = "SendConfirmedEmail arguments: SendEmail's, plus userConfirmation"),
    responses(
        (status = 200, body = Object, description = "SendEmailResponse"),
        (status = 400, body = GenericErrorResponse, description = "Malformed, or missing userConfirmation"),
        (status = 401, description = "Unauthorized"),
        (status = 403, body = GenericErrorResponse, description = "Not sent: no approval can be asked for here"),
        (status = 409, body = GenericErrorResponse, description = "Not sent: waiting for the person to approve it (on its card, or for a program with no session, on its approval page, where approving sends it), or they declined"),
        (status = 422, body = GenericErrorResponse, description = "Not sent: a blank confirmation, an inbox or attachment the user cannot use, or a delivery failure")))]
/// Send an email the person approved on its card (or sends themselves).
#[tracing::instrument(skip_all, fields(user_id = %user.authorization.user.macro_user_id), err(Debug))]
pub async fn send_confirmed_email(
    State(state): State<ApiContext>,
    user: MacroAuthorizationExtractor<DcsAuthorizationService, UserOrInternal>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<SendEmailResponse>, ConfirmedActionError> {
    run_confirmed::<SendConfirmedEmail, _>(
        state.tool_service_context.email_tool_context.clone(),
        &user,
        &headers,
        &body,
        SEND_CONFIRMED_EMAIL,
    )
    .await
}

#[utoipa::path(post, path = "/calendar/events/create-confirmed", operation_id = "create_confirmed_calendar_event",
    request_body(content = Object, description = "CreateConfirmedCalendarEvent arguments: CreateCalendarEvent's, plus userConfirmation"),
    responses(
        (status = 200, body = Object, description = "ToolCalendarEvent"),
        (status = 400, body = GenericErrorResponse, description = "Malformed, or missing userConfirmation"),
        (status = 401, description = "Unauthorized"),
        (status = 403, body = GenericErrorResponse, description = "Not created: no approval can be asked for here"),
        (status = 409, body = GenericErrorResponse, description = "Not created: waiting for the person to approve it (on its card, or for a program with no session, on its approval page, where approving creates it), or they declined"),
        (status = 422, body = GenericErrorResponse, description = "Not created: a blank confirmation, a calendar the user cannot write, or a provider failure")))]
/// Create a calendar event the person approved on its card (or creates themselves).
#[tracing::instrument(skip_all, fields(user_id = %user.authorization.user.macro_user_id), err(Debug))]
pub async fn create_confirmed_calendar_event(
    State(state): State<ApiContext>,
    user: MacroAuthorizationExtractor<DcsAuthorizationService, UserOrInternal>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<ToolCalendarEvent>, ConfirmedActionError> {
    run_confirmed::<CreateConfirmedCalendarEvent, _>(
        state.tool_service_context.calendar_tool_context.clone(),
        &user,
        &headers,
        &body,
        CREATE_CONFIRMED_CALENDAR_EVENT,
    )
    .await
}
