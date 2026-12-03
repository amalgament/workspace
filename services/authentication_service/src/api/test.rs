use super::{health, mount_at_root_and_prefix, own_billing_routes, swagger_ui};
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use tower::ServiceExt;

#[tokio::test]
async fn health_is_reachable_at_root_and_gateway_prefix() {
    for path in ["/health", "/auth/health"] {
        let response = mount_at_root_and_prefix(health::router())
            .oneshot(
                Request::builder()
                    .uri(path)
                    .method("GET")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
}

#[tokio::test]
async fn unprefixed_unknown_path_is_not_rewritten_onto_the_prefix() {
    let response = mount_at_root_and_prefix(health::router())
        .oneshot(
            Request::builder()
                .uri("/missing")
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn openapi_is_served_at_root_and_gateway_prefix() {
    let api = swagger_ui();

    for uri in ["/api-doc/openapi.json", "/auth/api-doc/openapi.json"] {
        let response = api
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .method("GET")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK, "{uri}");
    }
}

/// The API as it mounts AI billing: the summary, plans and internal routes
/// always, upstream's purchase and referral routes by the Stripe switch.
/// Stand-ins at the real paths answer 200, so a 404 means not mounted.
fn billing_api(own_stripe_billing: bool) -> axum::Router {
    use axum::routing::{get, patch, post};
    let read = axum::Router::new()
        .route("/ai-billing/summary", get(|| async { "summary" }))
        .route("/ai-billing/plans", get(|| async { "plans" }))
        .route("/internal/ai-billing/settle", post(|| async { "settle" }));
    let purchases = axum::Router::new()
        .route("/ai-billing/overage", patch(|| async { "overage" }))
        .route("/ai-billing/auto-reload", patch(|| async { "auto-reload" }))
        .route("/ai-billing/credits/checkout", post(|| async { "checkout" }))
        .route("/ai-billing/credits/purchase", post(|| async { "purchase" }));
    let referral = axum::Router::new()
        .route("/send", post(|| async { "send" }))
        .route("/code", get(|| async { "code" }));
    let computers = axum::Router::new()
        .route(
            "/team/computers",
            get(|| async { "list" }).post(|| async { "purchase" }),
        )
        .route("/team/computers/offers", get(|| async { "offers" }))
        .route("/team/computers/{id}/power", post(|| async { "power" }))
        .route("/team/computers/{id}/retry", post(|| async { "retry" }))
        .route(
            "/team/computers/{id}/cancel",
            post(|| async { "cancel" }).delete(|| async { "undo" }),
        )
        .route(
            "/team/computers/{id}/setup-complete",
            post(|| async { "setup" }),
        )
        .route("/team/computers/{id}/restore", post(|| async { "restore" }))
        .route("/team/computers/{id}/release", post(|| async { "release" }));
    read.merge(own_billing_routes(
        own_stripe_billing,
        purchases,
        referral,
        computers,
    ))
}

async fn billing_status(api: &axum::Router, method: &str, uri: &str) -> StatusCode {
    api.clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .method(method)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

const OWN_BILLING_ROUTES: [(&str, &str); 16] = [
    ("GET", "/team/computers"),
    ("POST", "/team/computers"),
    ("GET", "/team/computers/offers"),
    ("POST", "/team/computers/c1/power"),
    ("POST", "/team/computers/c1/retry"),
    ("POST", "/team/computers/c1/cancel"),
    ("DELETE", "/team/computers/c1/cancel"),
    ("POST", "/team/computers/c1/setup-complete"),
    ("POST", "/team/computers/c1/restore"),
    ("POST", "/team/computers/c1/release"),
    ("POST", "/ai-billing/credits/purchase"),
    ("POST", "/ai-billing/credits/checkout"),
    ("PATCH", "/ai-billing/auto-reload"),
    ("PATCH", "/ai-billing/overage"),
    ("POST", "/referral/send"),
    ("GET", "/referral/code"),
];

const KEPT_BILLING_ROUTES: [(&str, &str); 3] = [
    ("GET", "/ai-billing/summary"),
    ("GET", "/ai-billing/plans"),
    ("POST", "/internal/ai-billing/settle"),
];

#[tokio::test]
async fn without_own_stripe_billing_no_purchase_referral_or_computer_route_is_served() {
    use crate::service::own_stripe_billing::decide;
    // Stripe off; prepaid; and Stripe switched on by mistake under prepaid.
    for own in [
        decide(Some("false"), false),
        decide(Some("false"), true),
        decide(Some("true"), true),
        decide(None, true),
    ] {
        assert!(!own);
        let api = billing_api(own);

        for (method, uri) in OWN_BILLING_ROUTES {
            assert_eq!(
                billing_status(&api, method, uri).await,
                StatusCode::NOT_FOUND,
                "{method} {uri}"
            );
        }
        for (method, uri) in KEPT_BILLING_ROUTES {
            assert_eq!(
                billing_status(&api, method, uri).await,
                StatusCode::OK,
                "{method} {uri}"
            );
        }
    }
}

#[tokio::test]
async fn with_own_stripe_billing_every_billing_and_referral_route_is_served() {
    let api = billing_api(crate::service::own_stripe_billing::decide(Some("true"), false));

    for (method, uri) in OWN_BILLING_ROUTES.into_iter().chain(KEPT_BILLING_ROUTES) {
        assert_eq!(
            billing_status(&api, method, uri).await,
            StatusCode::OK,
            "{method} {uri}"
        );
    }
}
