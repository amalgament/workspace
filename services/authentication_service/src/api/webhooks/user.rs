use crate::api::context::ApiContext;
use axum::{Router, routing::post};

pub(in crate::api) mod create_user_webhook;
mod delete_user_webhook;
mod populate_jwt;
mod stripe_webhook;
mod update_name;

#[cfg(test)]
mod test;

/// The user webhooks. Read once at startup: where this deployment does not
/// bill through its own Stripe account, Stripe's webhook is not mounted, so
/// no event can be stored in the Stripe inbox to be applied later.
pub fn router() -> Router<ApiContext> {
    with_stripe_webhook(
        Router::new()
            .route("/", post(create_user_webhook::handler))
            .route("/delete", post(delete_user_webhook::handler))
            .route("/jwt", post(populate_jwt::handler))
            .route("/name", post(update_name::handler)),
        crate::service::own_stripe_billing::enabled(),
        post(stripe_webhook::handler),
    )
}

/// Add Stripe's webhook only when this deployment bills through Stripe.
fn with_stripe_webhook<S: Clone + Send + Sync + 'static>(
    router: Router<S>,
    stripe_billing: bool,
    webhook: axum::routing::MethodRouter<S>,
) -> Router<S> {
    if !stripe_billing {
        return router;
    }
    router.route("/stripe", webhook)
}
