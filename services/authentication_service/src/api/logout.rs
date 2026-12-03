use super::{
    context::{ApiContext, AuthorizationService},
    jwt_session::JwtSessionContext,
};
use crate::api::utils::{create_access_token_cookie, create_refresh_token_cookie};
#[cfg(test)]
mod test;

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use fusionauth::FusionAuthClient;
use macro_auth::headers::RefreshTokenExtractor;
use macro_authorization::{MacroAuthorizationExtractor, UserOrInternal};
use model::response::EmptyResponse;
use tower_cookies::{CookieManagerLayer, Cookies};

pub fn router() -> Router<ApiContext> {
    Router::new()
        .route("/", post(handler))
        .route("/", get(handler))
        .layer(CookieManagerLayer::new())
}

/// Initiates a passwordless login
#[utoipa::path(
        post,
        operation_id = "logout",
        path = "/logout",
        responses(
            (status = 200, body= EmptyResponse),
        )
    )]
#[tracing::instrument(skip(ctx, authorization, jwt_session, refresh_token, cookies), fields(user_id=%authorization.authorization.user.user_context.user_id, organization_id=?authorization.authorization.user.user_context.organization_id))]
pub async fn handler(
    State(ctx): State<ApiContext>,
    authorization: MacroAuthorizationExtractor<AuthorizationService, UserOrInternal>,
    JwtSessionContext(jwt_session): JwtSessionContext,
    refresh_token: Result<RefreshTokenExtractor, StatusCode>,
    cookies: Cookies,
) -> Result<Response, Response> {
    // Remove access token cookie
    let mut access_token_cookie = create_access_token_cookie("");
    access_token_cookie.set_expires(Some(time::OffsetDateTime::now_utc()));
    cookies.add(access_token_cookie);

    // Remove refresh token cookie
    let mut refresh_token_cookie = create_refresh_token_cookie("");
    refresh_token_cookie.set_expires(Some(time::OffsetDateTime::now_utc()));
    cookies.add(refresh_token_cookie);

    end_fusionauth_session(
        &ctx.auth_client,
        refresh_token
            .as_ref()
            .ok()
            .map(<RefreshTokenExtractor as AsRef<str>>::as_ref),
        jwt_session.as_ref().map(|jwt_context| jwt_context.tid.as_str()),
    )
    .await;

    Ok((StatusCode::OK, Json(EmptyResponse::default())).into_response())
}

/// Ends the FusionAuth side of a browser session. Clearing the cookies alone
/// leaves the refresh token valid at FusionAuth for its whole lifetime, so a
/// copy of it could still mint access tokens; it is revoked here. Then the
/// tenant logout runs, when the request used a FusionAuth session. Failures are
/// logged and never keep the cookies from being cleared.
#[tracing::instrument(skip_all, fields(refresh_token_present = refresh_token.is_some()))]
pub(crate) async fn end_fusionauth_session(
    auth_client: &FusionAuthClient,
    refresh_token: Option<&str>,
    tenant_id: Option<&str>,
) {
    if let Some(refresh_token) = refresh_token.filter(|token| !token.is_empty()) {
        let _revoked = auth_client
            .revoke_refresh_token(refresh_token)
            .await
            .inspect_err(|e| {
                tracing::warn!(error=?e, "unable to revoke the refresh token at logout");
            });
    }
    if let Some(tenant_id) = tenant_id {
        let _logged_out = auth_client.logout(tenant_id).await.inspect_err(|e| {
            tracing::warn!(error=?e, "error logging out");
        });
    }
}
