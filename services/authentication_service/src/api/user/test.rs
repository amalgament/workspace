use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode},
    routing::{get, post},
};
use tower::ServiceExt;

use super::{StripeRoutes, with_stripe_routes};
use crate::service::user::create_user::stripe_billing_off;

/// Stand-ins for the real handlers: each answers 200, so a 404 or 405 means
/// the route was not mounted.
fn stub_routes() -> StripeRoutes<()> {
    StripeRoutes {
        checkout: post(|| async { "checkout" }),
        portal: post(|| async { "portal" }),
        plan_status: get(|| async { "status" }),
        change_plan: post(|| async { "change" }),
        trial_eligibility: get(|| async { "trial" }),
    }
}

async fn status(router: &Router, method: Method, path: &str) -> StatusCode {
    router
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("infallible")
        .status()
}

/// Every Stripe route under `/user`, by method.
const STRIPE_ROUTES: [(Method, &str); 5] = [
    (Method::POST, "/stripe/checkoutv2"),
    (Method::POST, "/stripe/portal"),
    (Method::POST, "/stripe/plan"),
    (Method::GET, "/stripe/plan"),
    (Method::GET, "/stripe/trial_eligibility"),
];

/// The `/user` router with one route that is not Stripe billing beside the
/// Stripe ones.
fn user_router(own_stripe_billing: bool) -> Router {
    with_stripe_routes(
        Router::new().route("/me", get(|| async { "me" })),
        own_stripe_billing,
        stub_routes(),
    )
}

#[tokio::test]
async fn without_own_stripe_billing_no_stripe_route_is_mounted() {
    use crate::service::own_stripe_billing::decide;
    // Stripe off; prepaid; and Stripe switched on by mistake under prepaid.
    for own in [
        decide(Some("false"), false),
        decide(Some("false"), true),
        decide(Some("true"), true),
        decide(None, true),
    ] {
        assert!(!own);
        let router = user_router(own);
        for (method, path) in STRIPE_ROUTES {
            assert_eq!(
                status(&router, method.clone(), path).await,
                StatusCode::NOT_FOUND,
                "{method} {path}"
            );
        }
        // What is not Stripe billing stays.
        assert_eq!(status(&router, Method::GET, "/me").await, StatusCode::OK);
    }
}

#[tokio::test]
async fn with_own_stripe_billing_every_route_is_mounted() {
    use crate::service::own_stripe_billing::decide;
    let own = decide(Some("true"), false);
    assert!(own && decide(None, false));
    let router = user_router(own);

    for (method, path) in STRIPE_ROUTES {
        assert_eq!(
            status(&router, method.clone(), path).await,
            StatusCode::OK,
            "{method} {path}"
        );
    }
    assert_eq!(status(&router, Method::GET, "/me").await, StatusCode::OK);
}

#[test]
fn only_an_explicit_off_value_turns_stripe_billing_off() {
    for off in ["false", "off", "0", " FALSE "] {
        assert!(stripe_billing_off(Some(off)), "{off}");
    }
    for on in [None, Some("true"), Some("on"), Some("1"), Some("")] {
        assert!(!stripe_billing_off(on), "{on:?}");
    }
}
