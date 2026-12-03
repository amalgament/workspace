use super::macro_mcp_endpoint;
use macro_service_urls::McpServiceUrl;

#[test]
fn macro_mcp_endpoint_preserves_the_gateway_prefix() {
    for (base, expected) in [
        (McpServiceUrl::local(), "http://localhost:8101/mcp"),
        (
            McpServiceUrl::dev(),
            "https://dev-gateway.macro.com/mcp/mcp",
        ),
        (McpServiceUrl::prod(), "https://gateway.macro.com/mcp/mcp"),
    ] {
        assert_eq!(macro_mcp_endpoint(&base).unwrap().as_str(), expected);
    }
}

#[test]
fn macro_mcp_endpoint_appends_to_overridden_bases_with_or_without_a_trailing_slash() {
    for base in ["http://mcp-service:8080", "http://mcp-service:8080/"] {
        assert_eq!(
            macro_mcp_endpoint(&McpServiceUrl::from_static(base))
                .unwrap()
                .as_str(),
            "http://mcp-service:8080/mcp"
        );
    }
    assert_eq!(
        macro_mcp_endpoint(&McpServiceUrl::from_static(
            "https://example.com/proxy/mcp/"
        ))
        .unwrap()
        .as_str(),
        "https://example.com/proxy/mcp/mcp"
    );
}

#[test]
fn macro_mcp_endpoint_rejects_an_invalid_base_url() {
    assert!(macro_mcp_endpoint(&McpServiceUrl::from_static("not a url")).is_err());
}

#[test]
fn mcp_upstream_http_needs_local_or_the_explicit_setting() {
    use macro_env::Environment;
    assert!(super::mcp_upstream_allows_http(&Environment::Local, None));
    assert!(!super::mcp_upstream_allows_http(
        &Environment::Production,
        None
    ));
    assert!(!super::mcp_upstream_allows_http(
        &Environment::Production,
        Some("off")
    ));
    assert!(super::mcp_upstream_allows_http(
        &Environment::Production,
        Some("on")
    ));
}

/// Stand-ins for the voice and speech routes at their real paths: each
/// answers 200, so a 404 means the route is not served.
fn voice_and_speech_routes() -> axum::Router {
    use axum::routing::get;
    axum::Router::new()
        .route("/voices", get(|| async { "voices" }))
        .route("/voices/{model}/sample", get(|| async { "sample" }))
        .route("/brain/inference/stt", get(|| async { "stt" }))
        .route("/brain/inference/tts", get(|| async { "tts" }))
}

async fn get_status(router: &axum::Router, path: &str) -> axum::http::StatusCode {
    use tower::ServiceExt as _;
    router
        .clone()
        .oneshot(
            axum::http::Request::get(path)
                .body(axum::body::Body::empty())
                .expect("request"),
        )
        .await
        .expect("infallible")
        .status()
}

const VOICE_AND_SPEECH_PATHS: [&str; 4] = [
    "/voices",
    "/voices/some-model/sample",
    "/brain/inference/stt",
    "/brain/inference/tts",
];

#[tokio::test]
async fn a_prepaid_deployment_serves_no_voice_or_speech_route() {
    let served = super::unless_prepaid(voice_and_speech_routes(), true);

    for path in VOICE_AND_SPEECH_PATHS {
        assert_eq!(
            get_status(&served, path).await,
            axum::http::StatusCode::NOT_FOUND,
            "{path}"
        );
    }
}

#[tokio::test]
async fn without_prepaid_the_voice_and_speech_routes_are_served() {
    let served = super::unless_prepaid(voice_and_speech_routes(), false);

    for path in VOICE_AND_SPEECH_PATHS {
        assert_eq!(
            get_status(&served, path).await,
            axum::http::StatusCode::OK,
            "{path}"
        );
    }
}
