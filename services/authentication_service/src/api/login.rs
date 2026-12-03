use axum::{
    Router,
    routing::{get, post},
};
use tower::ServiceBuilder;
use tower_cookies::CookieManagerLayer;

use crate::api::ApiContext;
use crate::service::signup_policy::SignupPolicy;

use super::middleware;

#[cfg(test)]
mod test;

// needs to be public in api crate for swagger
pub(in crate::api) mod apple;
pub(in crate::api) mod password;
pub(in crate::api) mod passwordless;
pub(in crate::api) mod sso;

pub fn router(state: ApiContext) -> Router<ApiContext> {
    Router::new()
        .route(
            "/passwordless",
            post(passwordless::handler).layer(
                ServiceBuilder::new()
                    .layer(axum::middleware::from_fn_with_state(
                        state.authorization_state.clone(),
                        middleware::refuse_program_sign_in::handler,
                    ))
                    .layer(axum::middleware::from_fn_with_state(
                        state.clone(),
                        middleware::rate_limit::passwordless::handler,
                    )),
            ),
        )
        .merge(password_sign_in(
            &state.signup_policy,
            state.amalgament_bridge.is_some(),
            || {
                Router::new().route(
                    "/password",
                    post(password::handler)
                        .layer(ServiceBuilder::new().layer(CookieManagerLayer::new())),
                )
            },
        ))
        .route(
            "/apple",
            post(apple::handler).layer(ServiceBuilder::new().layer(CookieManagerLayer::new())),
        )
        .route("/sso", get(sso::handler))
}

/// Amalgament: `routes` (password sign-in) only where people sign in to this
/// service itself. Where the account site signs people in (accounts come only
/// from its identity bridge, or the bridge to it is configured), the route is
/// not mounted: it would take any account with a matching password and skip
/// the account site's sign-in rules. The production edge blocks it too; this
/// keeps it closed whatever the edge does.
pub(in crate::api) fn password_sign_in<S>(
    signup_policy: &SignupPolicy,
    account_site: bool,
    routes: impl FnOnce() -> Router<S>,
) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    if account_site || signup_policy.is_bridge_only() {
        return Router::new();
    }
    routes()
}
