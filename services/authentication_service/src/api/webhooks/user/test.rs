use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode},
    routing::post,
};
use tower::ServiceExt;

use super::with_stripe_webhook;

/// The other user webhooks stand in as one route beside Stripe's.
fn router(stripe_billing: bool) -> Router {
    with_stripe_webhook(
        Router::new().route("/name", post(|| async { StatusCode::OK })),
        stripe_billing,
        post(|| async { StatusCode::OK }),
    )
}

async fn status(router: &Router, path: &str) -> StatusCode {
    router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(path)
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("infallible")
        .status()
}

#[tokio::test]
async fn without_stripe_billing_the_stripe_webhook_is_not_served() {
    let router = router(false);

    assert_eq!(status(&router, "/stripe").await, StatusCode::NOT_FOUND);
    assert_eq!(status(&router, "/name").await, StatusCode::OK);
}

#[tokio::test]
async fn with_stripe_billing_the_stripe_webhook_is_served() {
    let router = router(true);

    assert_eq!(status(&router, "/stripe").await, StatusCode::OK);
    assert_eq!(status(&router, "/name").await, StatusCode::OK);
}

/// A `STRIPE_ENABLED` turned on by mistake does not bring the webhook back
/// on a prepaid deployment.
#[tokio::test]
async fn under_prepaid_the_stripe_webhook_is_not_served_whatever_the_stripe_switch() {
    use crate::service::own_stripe_billing::decide;
    for stripe_enabled in [Some("true"), None, Some("false")] {
        let router = router(decide(stripe_enabled, true));
        assert_eq!(
            status(&router, "/stripe").await,
            StatusCode::NOT_FOUND,
            "{stripe_enabled:?}"
        );
    }
}
