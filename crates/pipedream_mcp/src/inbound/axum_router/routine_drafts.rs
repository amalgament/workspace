//! A routine run creates a draft in a teammate's own mailbox, through their
//! connection, once they allowed it ("Let team routines create drafts in
//! your Outlook? They can't send."). Only a routine's run may call it: the
//! credential must sign the routine (`routine_id`), and it acts for the
//! routine's owner. A draft is not outward (it reaches no one until the
//! teammate sends it); no send is ever run here. See the crate's
//! `SECURITY.md`.

use axum::Json;
use axum::extract::State;
use macro_authorization::{MacroAuthorizationExtractor, MacroAuthorizationService, UserOrInternal};
use macro_user_id::cowlike::CowLike;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{PipedreamHandlerErr, PipedreamRouterState};
use crate::domain::models::{MacroUserIdStr, UseOutcome};
use crate::domain::ports::{ConnectedAppProxy, ConnectionShares, ConnectionStore, ProxyPurpose};
use crate::domain::service::sharing::{
    RoutineDraftUse, UseGrant, UseRefusal, authorize_routine_draft,
};

/// Told when the app did not answer: the draft may or may not exist.
const PROVIDER_FAILED: &str = "The app did not answer, so the draft may or may not have been created. Check the teammate's drafts before trying again.";

/// Create one draft in a teammate's mailbox.
#[derive(Debug, Deserialize, ToSchema)]
pub struct RoutineDraftRequest {
    /// The teammate whose connection the routine uses (their user id), for
    /// example the assigned loan officer.
    pub member: String,
    /// The connection's app (`outlook` or `gmail`).
    pub app: String,
    /// The draft action, for example `OUTLOOK_CREATE_DRAFT`.
    pub action: String,
    /// The action's arguments, matching its input schema.
    #[serde(default)]
    pub arguments: serde_json::Map<String, serde_json::Value>,
}

/// The draft the app created.
#[derive(Debug, Serialize, ToSchema)]
pub struct RoutineDraftResponse {
    /// The app.
    pub app: String,
    /// The action run.
    pub action: String,
    /// What the app answered (the draft).
    pub data: serde_json::Value,
}

impl From<UseRefusal> for PipedreamHandlerErr {
    fn from(refusal: UseRefusal) -> Self {
        match refusal {
            refusal @ UseRefusal::Unavailable(_) => {
                PipedreamHandlerErr::Unavailable(refusal.to_string())
            }
            refusal => PipedreamHandlerErr::Forbidden(refusal.to_string()),
        }
    }
}

#[utoipa::path(
    post,
    path = "/pipedream/mcp/routine-drafts",
    tag = "pipedream-mcp",
    operation_id = "create_routine_member_draft",
    request_body = RoutineDraftRequest,
    responses(
        (status = 200, body = RoutineDraftResponse),
        (status = 403, body = model_error_response::ErrorResponse),
        (status = 502, body = model_error_response::ErrorResponse),
    )
)]
/// Create a draft in a teammate's own mailbox from a routine's run. Refused
/// in plain words unless the teammate allowed team routines (or this one)
/// to create drafts in that app; never sends.
#[tracing::instrument(skip_all, err, fields(app = %body.app, action = %body.action, routine_id = tracing::field::Empty, outcome = tracing::field::Empty))]
pub async fn create_routine_draft<S, P, Auth>(
    State(state): State<PipedreamRouterState<S, P, Auth>>,
    authorization: MacroAuthorizationExtractor<Auth, UserOrInternal>,
    Json(body): Json<RoutineDraftRequest>,
) -> Result<Json<RoutineDraftResponse>, PipedreamHandlerErr>
where
    S: ConnectionStore + ConnectionShares,
    P: ConnectedAppProxy,
    Auth: MacroAuthorizationService,
    anyhow::Error: From<S::Err>,
{
    let span = tracing::Span::current();
    let user = &authorization.authorization.user;
    // The run is signed beside the routine: the run's outside actions share
    // one per-run limit, so a credential without it is not a run's.
    let (Some(routine_id), Some(run_id)) = (user.routine_id, user.routine_run_id) else {
        return Err(PipedreamHandlerErr::Forbidden(
            "Only a routine's run can create drafts in a teammate's mailbox.".into(),
        ));
    };
    span.record("routine_id", tracing::field::display(routine_id));
    let routine_owner = &user.macro_user_id;
    let member: MacroUserIdStr<'static> = MacroUserIdStr::parse_from_str(&body.member)
        .map(CowLike::into_owned)
        .map_err(|_| PipedreamHandlerErr::BadRequest("member is not a user id".into()))?;
    let proxy = state.pipedream.clone().ok_or(PipedreamHandlerErr::PipedreamNotConfigured)?;
    let grant = authorize_routine_draft(
        state.store.as_ref(),
        state.support_roles.as_ref(),
        state.routine_owners.as_ref(),
        RoutineDraftUse {
            routine_owner,
            routine_id,
            member: &member,
            app_slug: &body.app,
            action: &body.action,
        },
    )
    .await
    .inspect_err(|_| {
        span.record("outcome", "refused");
    })?;
    let (connection, use_id) = match grant {
        UseGrant::Own(connection) => (connection, None),
        UseGrant::Shared { shared, use_id, .. } => (shared.connection, Some(use_id)),
    };
    let finish = |outcome: UseOutcome| {
        let store = state.store.clone();
        async move {
            if let Some(id) = use_id {
                let _ = store.finish_use(id, outcome).await.inspect_err(|error| {
                    tracing::error!(error = ?error, "could not finish a routine draft use");
                });
            }
        }
    };
    // The routine's owner is charged, as for their own outside actions, and
    // the run's per-run limit applies; a draft touches someone else's
    // mailbox, so it is not self-only.
    let tool = format!("{}:{}", body.app, body.action);
    let run = run_id.to_string();
    let charge = match ai_toolset::outside::meter() {
        Some(meter) => match meter
            .admit(
                routine_owner,
                &tool,
                ai_toolset::outside::CallOrigin::UnattendedRun(&run),
                ai_toolset::outside::Reach::Others,
            )
            .await
        {
            Ok(ai_toolset::outside::OutsideGate::Run { charge }) => charge,
            Ok(ai_toolset::outside::OutsideGate::Refuse(text)) => {
                finish(UseOutcome::Refused).await;
                span.record("outcome", "refused");
                return Err(PipedreamHandlerErr::Forbidden(text));
            }
            Err(()) => {
                finish(UseOutcome::Refused).await;
                span.record("outcome", "refused");
                return Err(PipedreamHandlerErr::Unavailable(
                    ai_toolset::outside::PAUSED.to_owned(),
                ));
            }
        },
        None => None,
    };
    let arguments = serde_json::Value::Object(body.arguments);
    let answer = proxy
        .execute_tool(&connection, &body.action, &arguments, ProxyPurpose::Write)
        .await;
    let succeeded = matches!(&answer, Ok(answer) if answer.successful);
    if let (Some(charge), Some(meter)) = (charge, ai_toolset::outside::meter()) {
        meter.finish(routine_owner, charge, succeeded).await;
    }
    finish(if succeeded { UseOutcome::Ok } else { UseOutcome::Error }).await;
    span.record("outcome", if succeeded { "ok" } else { "error" });
    match answer {
        Ok(answer) if answer.successful => Ok(Json(RoutineDraftResponse {
            app: body.app,
            action: body.action,
            data: answer.data,
        })),
        Ok(answer) => Err(PipedreamHandlerErr::Forbidden(answer.error.unwrap_or_else(
            || "The app refused to create the draft.".to_owned(),
        ))),
        Err(error) => {
            tracing::warn!(error = ?error, "a routine draft call failed");
            Err(PipedreamHandlerErr::Unavailable(PROVIDER_FAILED.to_owned()))
        }
    }
}
