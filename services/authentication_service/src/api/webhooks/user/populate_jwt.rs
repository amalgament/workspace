use crate::api::context::{ApiContext, AuthorizationService};
use axum::{
    Json,
    extract::{self, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use macro_authorization::{InternalOnly, MacroAuthorizationExtractor};
use macro_user_id::{cowlike::CowLike, user_id::MacroUserIdStr};
use model::{
    authentication::webhooks::populate_jwt::{PopulateJwtWebhook, PopulateJwtWebhookResponse},
    user::UserInfoWithMacroUserId,
};

/// Populate user jwt webhook
#[tracing::instrument(skip(ctx, req, _internal_authorization))]
pub async fn handler(
    State(ctx): State<ApiContext>,
    _internal_authorization: MacroAuthorizationExtractor<AuthorizationService, InternalOnly>,
    extract::Json(req): extract::Json<PopulateJwtWebhook>,
) -> Result<Response, Response> {
    let email = req.email.to_lowercase();

    tracing::trace!(email, "populating user");

    let UserInfoWithMacroUserId {
        id: user_id,
        organization_id,
        email: _,
        macro_user_id,
    } = macro_db_client::user::get::get_user_info_by_email(&ctx.db, &email)
        .await
        .map_err(|e| {
            tracing::error!(email, "failed to get user info");
            (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()
        })?;

    // Every login and every refresh passes through here, so this is where a
    // user linked to the Amalgament platform is held to the platform's
    // membership, whichever way they signed in (Amalgament handoff, password,
    // SSO). Refusing leaves FusionAuth to issue a token without the Macro
    // claims, which no Macro service accepts.
    if let Some(bridge) = ctx.amalgament_bridge.as_ref() {
        let actor = MacroUserIdStr::parse_from_str(&user_id)
            .map(CowLike::into_owned)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
        match bridge.session_still_current(&actor).await {
            Ok(true) => bridge.support_session_confirmed(&actor).await,
            Ok(false) => {
                tracing::info!("amalgament membership ended; withholding macro claims");
                return Err(StatusCode::FORBIDDEN.into_response());
            }
            Err(e) => {
                tracing::warn!(error=?e, "amalgament membership could not be confirmed");
                return Err(StatusCode::SERVICE_UNAVAILABLE.into_response());
            }
        }
    }

    Ok((
        StatusCode::OK,
        Json(PopulateJwtWebhookResponse {
            user_id,
            organization_id,
            root_macro_id: macro_user_id,
        }),
    )
        .into_response())
}
