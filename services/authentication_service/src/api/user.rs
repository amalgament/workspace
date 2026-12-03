use axum::{
    Router,
    routing::{MethodRouter, delete, get, patch, post, put},
};
use tower_cookies::CookieManagerLayer;

use crate::api::{ApiContext, context::EntityAccessServiceType};

// needs to be public in api crate for swagger
pub(in crate::api) mod agent_setup;
pub(in crate::api) mod delete_user;
pub(in crate::api) mod get_legacy_user_permissions;
pub(in crate::api) mod get_name;
pub(in crate::api) mod get_user_info;
pub(in crate::api) mod get_user_link_exists;
pub(in crate::api) mod get_user_organization;
pub(in crate::api) mod get_user_quota;
pub(in crate::api) mod patch_ai_consent;
pub(in crate::api) mod patch_tutorial;
pub(in crate::api) mod patch_user_group;
pub(in crate::api) mod patch_user_onboarding;
pub(in crate::api) mod post_get_names;
pub(in crate::api) mod post_get_names_with_email;
pub(in crate::api) mod post_profile_pictures;
pub(in crate::api) mod profile_picture_change;
pub(in crate::api) mod put_name;
pub(in crate::api) mod put_profile_picture;
pub(in crate::api) mod put_profile_picture_file;
pub(in crate::api) mod stripe;

#[cfg(test)]
mod test;

/// The user routes. Read once at startup: where this deployment does not bill
/// through its own Stripe account, none of the Stripe routes is mounted
/// (checkout, portal, plan change, plan status, trial eligibility), so they
/// cannot reach Stripe.
pub fn router() -> Router<ApiContext> {
    with_stripe_routes(
        router_with_auth(),
        crate::service::own_stripe_billing::enabled(),
        StripeRoutes {
            checkout: post(
                stripe::create_checkout_session_v2::create_checkout_session::<
                    EntityAccessServiceType,
                >,
            ),
            portal: post(stripe::create_portal_session::create_portal_session),
            plan_status: get(stripe::subscription_status::subscription_status),
            change_plan: post(stripe::change_plan::change_plan),
            trial_eligibility: get(stripe::trial_eligibility::trial_eligibility),
        },
    )
    .layer(CookieManagerLayer::new())
}

/// The Stripe routes, before deciding which to mount.
struct StripeRoutes<S> {
    /// Start a Stripe checkout. Moves money.
    checkout: MethodRouter<S>,
    /// Open the Stripe billing portal. Moves money.
    portal: MethodRouter<S>,
    /// Read the current plan from the Stripe subscription.
    plan_status: MethodRouter<S>,
    /// Change the plan. Moves money.
    change_plan: MethodRouter<S>,
    /// Whether a Stripe trial is on offer.
    trial_eligibility: MethodRouter<S>,
}

/// Add the Stripe routes, all of them or none: only when this deployment
/// bills through its own Stripe account.
fn with_stripe_routes<S: Clone + Send + Sync + 'static>(
    router: Router<S>,
    stripe_billing: bool,
    routes: StripeRoutes<S>,
) -> Router<S> {
    if !stripe_billing {
        return router;
    }
    router
        .route("/stripe/checkoutv2", routes.checkout)
        .route("/stripe/portal", routes.portal)
        .route("/stripe/plan", routes.plan_status.merge(routes.change_plan))
        .route("/stripe/trial_eligibility", routes.trial_eligibility)
}

fn router_with_auth() -> Router<ApiContext> {
    Router::new()
        .route("/me", get(get_user_info::handler))
        .route("/me", delete(delete_user::handler))
        .route("/profile_pictures", post(post_profile_pictures::handler))
        .route("/profile_picture", put(put_profile_picture::handler))
        .route(
            "/profile_picture/file",
            post(put_profile_picture_file::create_upload_handler)
                .put(put_profile_picture_file::handler),
        )
        .route("/agent_setup", post(agent_setup::handler))
        .route("/name", put(put_name::handler))
        .route("/name", get(get_name::handler))
        .route("/get_names", post(post_get_names::handler_external))
        .route(
            "/get_names_with_email",
            post(post_get_names_with_email::handler),
        )
        .route("/link_exists", get(get_user_link_exists::handler))
        .route("/tutorial", patch(patch_tutorial::handler))
        .route("/ai_consent", patch(patch_ai_consent::handler))
        .route("/quota", get(get_user_quota::handler))
        .route(
            "/legacy_user_permissions",
            get(get_legacy_user_permissions::handler),
        )
        .route("/organization", get(get_user_organization::handler))
        .route("/group", patch(patch_user_group::handler))
        .route("/onboarding", patch(patch_user_onboarding::handler))
}
