use super::*;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use tower::ServiceExt;

async fn get_status(app: Router, path: &str) -> StatusCode {
    app.oneshot(
        Request::builder()
            .uri(path)
            .method("GET")
            .body(Body::empty())
            .unwrap(),
    )
    .await
    .unwrap()
    .status()
}

#[tokio::test]
async fn health_is_reachable_at_gateway_prefix() {
    for (path, expected) in [
        ("/cognition/health", StatusCode::OK),
        ("/health", StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            get_status(mount_router(health::router()), path).await,
            expected,
            "{path}"
        );
    }
}

#[tokio::test]
async fn unprefixed_unknown_path_is_not_rewritten_onto_the_prefix() {
    assert_eq!(
        get_status(mount_router(health::router()), "/missing").await,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn openapi_is_served_at_gateway_prefix() {
    for (path, expected) in [
        ("/cognition/api-doc/openapi.json", StatusCode::OK),
        ("/api-doc/openapi.json", StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            get_status(mount_router(Router::new()), path).await,
            expected,
            "{path}"
        );
    }
}

#[tokio::test]
async fn prefixed_openapi_declares_the_cognition_server() {
    let response = mount_router(Router::new())
        .oneshot(
            Request::builder()
                .uri("/cognition/api-doc/openapi.json")
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let spec: serde_json::Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        spec["servers"][0]["url"].as_str(),
        Some(GATEWAY_PATH_PREFIX)
    );
}

/// Stand-ins for the web search and fetch routes at their real paths,
/// merged beside another route as the cognition router merges them.
fn with_web_routes(prepaid_required: bool) -> axum::Router {
    use axum::routing::post;
    let web = axum::Router::new()
        .route("/web/search", post(|| async { "search" }))
        .route("/web/fetch", post(|| async { "fetch" }));
    axum::Router::new()
        .route("/decisions", post(|| async { "decisions" }))
        .merge(crate::unless_prepaid(web, prepaid_required))
}

async fn post_status(router: &axum::Router, path: &str) -> axum::http::StatusCode {
    use tower::ServiceExt as _;
    router
        .clone()
        .oneshot(
            axum::http::Request::post(path)
                .body(axum::body::Body::empty())
                .expect("request"),
        )
        .await
        .expect("infallible")
        .status()
}

#[tokio::test]
async fn a_prepaid_deployment_serves_no_web_search_or_fetch_route() {
    let router = with_web_routes(true);

    for path in ["/web/search", "/web/fetch"] {
        assert_eq!(
            post_status(&router, path).await,
            axum::http::StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    // The routes beside them are untouched.
    assert_eq!(
        post_status(&router, "/decisions").await,
        axum::http::StatusCode::OK
    );
}

#[tokio::test]
async fn without_prepaid_web_search_and_fetch_are_served() {
    let router = with_web_routes(false);

    for path in ["/web/search", "/web/fetch", "/decisions"] {
        assert_eq!(
            post_status(&router, path).await,
            axum::http::StatusCode::OK,
            "{path}"
        );
    }
}
