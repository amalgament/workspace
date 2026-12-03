//! Connecting Gmail, Google Calendar and Outlook through Composio, the
//! schedules of Composio links, and "Refresh now".
//!
//! The web starts a flow, sends the user to `redirect_url`, and calls
//! `complete` until the account is active (404 until then), as the app
//! connectors do. A Gmail connection then starts Google Calendar's own flow
//! for the new link.

use crate::api::context::{ApiContext, AuthorizationService};
use crate::api::email::links::access::InboxActionError;
use crate::composio_mail::connect::{self, ConnectActor, ConnectError};
use crate::composio_mail::store::{self, RefreshOutcome};
use crate::composio_mail::{REFRESH_THROTTLE_SECS, Toolkit};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use calendar_events::domain::models::{
    CalendarGrantIntent, GOOGLE_CALENDAR_SCOPES, GoogleScopeSet,
};
use chrono::{DateTime, Utc};
use macro_authorization::{MacroAuthorizationExtractor, UserOrInternal};
use model::response::{EmptyResponse, ErrorResponse};
use pipedream_mcp::domain::ports::PipedreamConnect;
use pipedream_mcp::outbound::composio::ComposioMail;
use utoipa::ToSchema;
use uuid::Uuid;

/// Starts a Composio connection.
#[derive(Debug, serde::Deserialize, ToSchema)]
pub struct StartComposioRequest {
    /// What to connect.
    pub toolkit: Toolkit,
    /// The Gmail link Google Calendar attaches to; required for
    /// `googlecalendar`.
    pub link_id: Option<Uuid>,
}

/// Where the user authorizes the connection.
#[derive(Debug, serde::Serialize, ToSchema)]
pub struct StartComposioResponse {
    /// The consent page to send the user to.
    pub redirect_url: String,
    /// The pending account to complete once the user finishes.
    pub connected_account_id: String,
}

/// Completes a Composio connection.
#[derive(Debug, serde::Deserialize, ToSchema)]
pub struct CompleteComposioRequest {
    /// What was connected.
    pub toolkit: Toolkit,
    /// The account `start` answered with.
    pub connected_account_id: String,
    /// The Gmail link Google Calendar attaches to; required for
    /// `googlecalendar`.
    pub link_id: Option<Uuid>,
}

/// The link the connection backs.
#[derive(Debug, serde::Serialize, ToSchema)]
pub struct CompleteComposioResponse {
    /// The inbox link.
    pub link_id: Uuid,
    /// Whether the link was created by this call (not a reconnect).
    pub created: bool,
}

/// The schedule of one Composio link.
#[derive(Debug, serde::Serialize, ToSchema)]
pub struct ComposioLinkSchedule {
    /// The inbox link.
    pub link_id: Uuid,
    /// When mail last finished syncing.
    pub last_synced_at: Option<DateTime<Utc>>,
    /// How often the link syncs, in seconds.
    pub interval_seconds: i32,
    /// When "Refresh now" can next be used.
    pub refresh_available_at: Option<DateTime<Utc>>,
    /// True when syncing has stopped until the account is reconnected.
    pub needs_reconnect: bool,
}

/// The caller's Composio links.
#[derive(Debug, serde::Serialize, ToSchema)]
pub struct ListComposioLinksResponse {
    /// One entry per Composio link the caller can open.
    pub links: Vec<ComposioLinkSchedule>,
}

/// Composio connection failures, as HTTP answers.
#[derive(Debug, thiserror::Error)]
pub enum ComposioApiError {
    /// Composio is not configured on this deployment.
    #[error("connecting mail through Composio is not configured")]
    Disabled,
    #[error(transparent)]
    Connect(#[from] ConnectError),
}

impl IntoResponse for ComposioApiError {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::Disabled => StatusCode::NOT_IMPLEMENTED,
            Self::Connect(error) => match error {
                ConnectError::NotFound => StatusCode::NOT_FOUND,
                ConnectError::BadRequest(_) => StatusCode::BAD_REQUEST,
                ConnectError::Conflict(_) => StatusCode::CONFLICT,
                ConnectError::InboxLimitReached => StatusCode::CONFLICT,
                ConnectError::Provider(_) => StatusCode::BAD_GATEWAY,
                ConnectError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
            },
        };
        if status.is_server_error() {
            tracing::error!(error = ?self, "Composio mail request failed");
        }
        if matches!(self, Self::Connect(ConnectError::InboxLimitReached)) {
            return (
                status,
                Json(crate::api::email::init::InitErrorCodeResponse {
                    code: email::domain::inbox_entitlement::INBOX_LIMIT_CODE.to_string(),
                    message: self.to_string(),
                }),
            )
                .into_response();
        }
        let message = match &self {
            Self::Connect(ConnectError::Internal(_)) => "internal error".to_owned(),
            other => other.to_string(),
        };
        (
            status,
            Json(ErrorResponse {
                message: message.into(),
            }),
        )
            .into_response()
    }
}

fn actor(
    authorization: &MacroAuthorizationExtractor<AuthorizationService, UserOrInternal>,
) -> ConnectActor {
    ConnectActor {
        macro_id: authorization.authorization.user.macro_user_id.clone(),
        fusion_user_id: authorization
            .authorization
            .user
            .user_context
            .fusion_user_id
            .clone(),
    }
}

/// Composio as inboxes use it: accounts held under the user's mail id.
fn composio(ctx: &ApiContext) -> Result<ComposioMail, ComposioApiError> {
    ctx.composio
        .clone()
        .map(ComposioMail)
        .ok_or(ComposioApiError::Disabled)
}

/// Start connecting Gmail, Google Calendar or Outlook through Composio.
#[utoipa::path(
    post,
    tag = "Links",
    path = "/email/links/composio/start",
    operation_id = "start_composio_link",
    request_body = StartComposioRequest,
    responses(
        (status = 200, body = StartComposioResponse),
        (status = 400, body = ErrorResponse),
        (status = 401, body = ErrorResponse),
        (status = 404, body = ErrorResponse),
        (status = 501, body = ErrorResponse),
        (status = 502, body = ErrorResponse),
    )
)]
#[tracing::instrument(skip(ctx, authorization), fields(user_id = authorization.authorization.user.user_context.user_id), err)]
pub async fn start_handler(
    State(ctx): State<ApiContext>,
    authorization: MacroAuthorizationExtractor<AuthorizationService, UserOrInternal>,
    Json(request): Json<StartComposioRequest>,
) -> Result<Response, ComposioApiError> {
    let composio = &composio(&ctx)?;
    if request.toolkit == Toolkit::Googlecalendar && request.link_id.is_none() {
        return Err(ConnectError::BadRequest("Google Calendar needs the Gmail link").into());
    }
    let (redirect_url, connected_account_id) =
        connect::start(composio, &actor(&authorization), request.toolkit).await?;
    Ok(Json(StartComposioResponse {
        redirect_url,
        connected_account_id,
    })
    .into_response())
}

/// Complete a Composio connection once the user authorized it. Answers 404
/// until the account is active.
#[utoipa::path(
    post,
    tag = "Links",
    path = "/email/links/composio/complete",
    operation_id = "complete_composio_link",
    request_body = CompleteComposioRequest,
    responses(
        (status = 200, body = CompleteComposioResponse),
        (status = 400, body = ErrorResponse),
        (status = 401, body = ErrorResponse),
        (status = 404, body = ErrorResponse),
        (status = 409, body = ErrorResponse, description = "The mailbox is held elsewhere, or the inbox limit is reached (body `{code: \"INBOX_LIMIT_REACHED\", message}`)."),
        (status = 501, body = ErrorResponse),
        (status = 502, body = ErrorResponse),
    )
)]
#[tracing::instrument(skip(ctx, authorization, request), fields(user_id = authorization.authorization.user.user_context.user_id, toolkit = ?request.toolkit), err)]
pub async fn complete_handler(
    State(ctx): State<ApiContext>,
    authorization: MacroAuthorizationExtractor<AuthorizationService, UserOrInternal>,
    Json(request): Json<CompleteComposioRequest>,
) -> Result<Response, ComposioApiError> {
    let composio = &composio(&ctx)?;
    let actor = actor(&authorization);
    // An AI app connection's account never backs an inbox.
    if store::is_app_connection(&ctx.db, &request.connected_account_id)
        .await
        .map_err(ConnectError::from)?
    {
        return Err(ConnectError::Conflict(
            "this account is connected as an app and cannot back an inbox",
        )
        .into());
    }
    let connection = connect::verify_account(
        composio,
        &actor,
        request.toolkit,
        &request.connected_account_id,
    )
    .await?;
    let composio_user_id = composio.external_user_id(&actor.macro_id);

    let connected = match request.toolkit {
        Toolkit::Gmail => {
            let profile = connect::read_gmail_profile(composio, &connection).await?;
            if let Some(native) =
                connect::native_gmail_link(&ctx.db, &actor, &profile.email).await?
            {
                // Stop the watch with the native token, drop the cached token
                // and remove the FusionAuth grant before the link moves over.
                crate::outbound::inbox_lifecycle::remove_provider_link(
                    &ctx.email_api,
                    &ctx.auth_service_client,
                    &ctx.redis_client,
                    &native,
                )
                .await;
            }
            connect::connect_gmail(&ctx.db, &actor, &connection, &composio_user_id, &profile)
                .await?
        }
        Toolkit::Outlook => {
            let identity = connect::read_outlook_identity(composio, &connection).await?;
            connect::connect_outlook(&ctx.db, &actor, &connection, &composio_user_id, &identity)
                .await?
        }
        Toolkit::Googlecalendar => {
            let link_id = request.link_id.ok_or(ConnectError::BadRequest(
                "Google Calendar needs the Gmail link",
            ))?;
            let calendar_email =
                connect::read_google_calendar_identity(composio, &connection).await?;
            let replaced = match connect::attach_google_calendar(
                &ctx.db,
                &actor,
                link_id,
                &connection,
                &composio_user_id,
                &calendar_email,
            )
            .await
            {
                Ok(replaced) => replaced,
                Err(error) => {
                    // The new account backs nothing; don't leave its grant at Composio.
                    crate::composio_mail::deletions::delete_accounts(
                        composio,
                        &ctx.db,
                        std::slice::from_ref(&connection.account_id),
                    )
                    .await;
                    return Err(error.into());
                }
            };
            ctx.calendar_service
                .apply_google_grant(
                    link_id,
                    GoogleScopeSet::from_scopes(GOOGLE_CALENDAR_SCOPES.map(str::to_owned)),
                    CalendarGrantIntent::CalendarRequested,
                )
                .await
                .map_err(|error| {
                    ConnectError::Internal(anyhow::anyhow!(
                        "failed to enable Google Calendar: {error:?}"
                    ))
                })?;
            crate::composio_mail::deletions::delete_accounts(
                composio,
                &ctx.db,
                replaced.as_slice(),
            )
            .await;
            return Ok(Json(CompleteComposioResponse {
                link_id,
                created: false,
            })
            .into_response());
        }
    };
    crate::composio_mail::deletions::delete_accounts(
        composio,
        &ctx.db,
        connected.replaced_account.as_slice(),
    )
    .await;
    if connected.created && request.toolkit == Toolkit::Gmail {
        crate::api::email::init::start_initial_backfill(&ctx, &connected.link)
            .await
            .map_err(|error| {
                ConnectError::Internal(anyhow::anyhow!("failed to start the first import: {error}"))
            })?;
    }
    Ok(Json(CompleteComposioResponse {
        link_id: connected.link.id,
        created: connected.created,
    })
    .into_response())
}

/// List the caller's Composio links with their sync schedule.
#[utoipa::path(
    get,
    tag = "Links",
    path = "/email/links/composio",
    operation_id = "list_composio_links",
    responses(
        (status = 200, body = ListComposioLinksResponse),
        (status = 401, body = ErrorResponse),
        (status = 500, body = ErrorResponse),
    )
)]
#[tracing::instrument(skip(ctx, authorization), fields(user_id = authorization.authorization.user.user_context.user_id), err)]
pub async fn list_handler(
    State(ctx): State<ApiContext>,
    authorization: MacroAuthorizationExtractor<AuthorizationService, UserOrInternal>,
) -> Result<Response, ComposioApiError> {
    let schedules = store::schedules_for_user(
        &ctx.db,
        authorization.authorization.user.macro_user_id.as_ref(),
    )
    .await
    .map_err(ConnectError::from)?;
    let throttle = chrono::Duration::seconds(REFRESH_THROTTLE_SECS);
    let links = schedules
        .into_iter()
        .map(|schedule| ComposioLinkSchedule {
            link_id: schedule.link_id,
            last_synced_at: schedule.last_synced_at,
            interval_seconds: schedule.interval_seconds,
            refresh_available_at: schedule.last_manual_at.map(|at| at + throttle),
            needs_reconnect: schedule.paused_reason.is_some(),
        })
        .collect();
    Ok(Json(ListComposioLinksResponse { links }).into_response())
}

/// "Refresh now": sync a Composio link's mail and calendar as soon as the
/// workers reach it. Owner only, at most once a minute per link, and a few
/// times a UTC day for a link on the daily cadence.
#[utoipa::path(
    post,
    tag = "Links",
    path = "/email/links/{link_id}/refresh",
    operation_id = "refresh_link",
    params(("link_id" = Uuid, Path, description = "Inbox link ID.")),
    responses(
        (status = 202, body = EmptyResponse),
        (status = 400, body = ErrorResponse),
        (status = 401, body = ErrorResponse),
        (status = 403, body = ErrorResponse),
        (status = 404, body = ErrorResponse),
        (status = 429, body = ErrorResponse),
    )
)]
#[tracing::instrument(skip(ctx, authorization), fields(user_id = authorization.authorization.user.user_context.user_id), err)]
pub async fn refresh_handler(
    State(ctx): State<ApiContext>,
    authorization: MacroAuthorizationExtractor<AuthorizationService, UserOrInternal>,
    Path(link_id): Path<Uuid>,
) -> Result<Response, InboxActionError> {
    // Upstream moved the inbox access check into the catalog service.
    let (_, access) = ctx
        .inbox_catalog
        .authorize(
            authorization.authorization.user.macro_user_id.as_ref(),
            link_id,
        )
        .await?;
    if access != email::domain::mailbox::catalog::InboxAccess::Own {
        return Err(InboxActionError::Forbidden);
    }
    let outcome = store::request_refresh(&ctx.db, link_id)
        .await
        .map_err(anyhow::Error::from)?;
    let (status, message, retry_after) = match outcome {
        RefreshOutcome::Refreshed => {
            return Ok((StatusCode::ACCEPTED, Json(EmptyResponse::default())).into_response());
        }
        RefreshOutcome::Throttled => (
            StatusCode::TOO_MANY_REQUESTS,
            "Refreshed less than a minute ago. Try again shortly.",
            REFRESH_THROTTLE_SECS,
        ),
        RefreshOutcome::DailyLimit => (
            StatusCode::TOO_MANY_REQUESTS,
            "This inbox has used today's manual syncs. Workspaces with credits sync hourly.",
            secs_until_utc_midnight(Utc::now()),
        ),
        RefreshOutcome::NotComposio => (
            StatusCode::BAD_REQUEST,
            "this inbox syncs as changes arrive",
            REFRESH_THROTTLE_SECS,
        ),
    };
    Ok((
        status,
        [(axum::http::header::RETRY_AFTER, retry_after.to_string())],
        Json(ErrorResponse {
            message: message.into(),
        }),
    )
        .into_response())
}

/// Seconds from `now` to the next UTC midnight, when a daily link's manual
/// refreshes start over.
fn secs_until_utc_midnight(now: DateTime<Utc>) -> i64 {
    now.date_naive()
        .succ_opt()
        .map(|tomorrow| (tomorrow.and_time(chrono::NaiveTime::MIN).and_utc() - now).num_seconds())
        .unwrap_or(REFRESH_THROTTLE_SECS)
        .max(1)
}
