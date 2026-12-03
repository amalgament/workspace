use super::*;
use crate::domain::model::{GitService, ProxyBody, RepoSlug};
use axum::body::to_bytes;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use http::Method;
use http::header::AUTHORIZATION;
use http_body_util::Empty;
use std::sync::Mutex;
use tower::ServiceExt;

/// Records what the router decided, and answers however it was built to.
struct SpyService {
    seen: Mutex<Vec<(String, EgressTarget)>>,
    answer: Option<EgressError>,
}

impl SpyService {
    fn accepting() -> Arc<Self> {
        Arc::new(Self {
            seen: Mutex::default(),
            answer: None,
        })
    }

    fn refusing(answer: EgressError) -> Arc<Self> {
        Arc::new(Self {
            seen: Mutex::default(),
            answer: Some(answer),
        })
    }

    fn targets(&self) -> Vec<EgressTarget> {
        self.seen
            .lock()
            .expect("lock")
            .iter()
            .map(|(_token, target)| target.clone())
            .collect()
    }

    fn tokens(&self) -> Vec<String> {
        self.seen
            .lock()
            .expect("lock")
            .iter()
            .map(|(token, _target)| token.clone())
            .collect()
    }
}

impl EgressService for SpyService {
    async fn proxy(
        &self,
        token: &SessionToken,
        target: EgressTarget,
        _request: ProxyRequest,
    ) -> Result<ProxyResponse, EgressError> {
        self.seen
            .lock()
            .expect("lock")
            .push((token.as_str().to_owned(), target));

        match &self.answer {
            None => {
                let body: ProxyBody = Empty::new().map_err(|never| match never {}).boxed_unsync();
                let mut response = http::Response::new(body);
                *response.status_mut() = StatusCode::ACCEPTED;
                Ok(response)
            }
            Some(EgressError::RepoUnavailable(repo)) => {
                Err(EgressError::RepoUnavailable(repo.clone()))
            }
            Some(EgressError::MethodNotAllowed(method)) => {
                Err(EgressError::MethodNotAllowed(method.clone()))
            }
            Some(EgressError::SessionClosed) => Err(EgressError::SessionClosed),
            Some(EgressError::GitNotApproved(reason)) => Err(EgressError::GitNotApproved(*reason)),
            Some(EgressError::RequestTooLarge) => Err(EgressError::RequestTooLarge),
            Some(EgressError::UnknownCustomServer(key)) => {
                Err(EgressError::UnknownCustomServer(key.clone()))
            }
            Some(EgressError::Upstream(_)) => {
                Err(EgressError::Upstream(rootcause::report!("unreachable")))
            }
            Some(_) => Err(EgressError::Unauthenticated("refused by the spy")),
        }
    }
}

async fn call(service: &Arc<SpyService>, request: Request) -> Response {
    egress_router(EgressRouterState::new(Arc::clone(service)))
        .oneshot(request)
        .await
        .expect("infallible")
}

fn get(uri: &str, authorization: Option<&str>) -> Request {
    let mut builder = Request::builder().method(Method::GET).uri(uri);
    if let Some(value) = authorization {
        builder = builder.header(AUTHORIZATION, value);
    }
    builder.body(Body::empty()).expect("request")
}

async fn body_text(response: Response) -> String {
    let bytes = to_bytes(response.into_body(), 64 * 1024)
        .await
        .expect("body");
    String::from_utf8(bytes.to_vec()).expect("utf8")
}

#[tokio::test]
async fn serves_health_without_a_token() {
    let service = SpyService::accepting();
    let response = call(&service, get("/health", None)).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_text(response).await, "ok");
}

#[tokio::test]
async fn routes_a_slug_to_an_mcp_target() {
    let service = SpyService::accepting();
    let response = call(&service, get("/mcp/datadog", Some("Bearer session"))).await;

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(
        service.targets(),
        [EgressTarget::McpServer(McpDestination::Connected(
            McpServerSlug::parse("datadog").expect("slug")
        ))]
    );
}

/// A custom server's key rides its own route, and only a key-shaped segment
/// is routed: anything else is "nothing served here", with no hint about
/// which of the two it was.
#[tokio::test]
async fn routes_a_key_to_a_custom_mcp_target() {
    let key = CustomMcpServerKey::for_url("https://wiki.example.com/mcp");
    let service = SpyService::accepting();
    let response = call(
        &service,
        get(&format!("/mcp-custom/{key}"), Some("Bearer session")),
    )
    .await;

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(
        service.targets(),
        [EgressTarget::McpServer(McpDestination::Custom(key))]
    );

    let response = call(
        &service,
        get("/mcp-custom/not-a-key", Some("Bearer session")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        service.targets().len(),
        1,
        "an unparseable key never reaches the service"
    );
}

/// git speaks to us through a credential helper, which can only present a
/// token as a Basic password. Both spellings have to reach the same session.
#[tokio::test]
async fn accepts_the_token_as_a_bearer_or_as_a_basic_password() {
    let service = SpyService::accepting();

    call(&service, get("/mcp/datadog", Some("Bearer the-token"))).await;
    let basic = format!("Basic {}", BASE64.encode("x-access-token:the-token"));
    call(&service, get("/mcp/datadog", Some(&basic))).await;

    assert_eq!(service.tokens(), ["the-token", "the-token"]);
}

#[tokio::test]
async fn a_request_without_a_token_never_reaches_the_service() {
    let service = SpyService::accepting();
    let response = call(&service, get("/mcp/datadog", None)).await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(service.targets().is_empty());
}

/// The sandbox's remote is just `<egress>/git`; git appends the smart-HTTP
/// suffix itself, and there is nowhere in the route for it to name a
/// repository.
#[tokio::test]
async fn routes_a_git_path_to_an_allowlisted_endpoint() {
    let service = SpyService::accepting();
    let response = call(
        &service,
        get(
            "/git/info/refs?service=git-upload-pack",
            Some("Bearer session"),
        ),
    )
    .await;

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(
        service.targets(),
        [EgressTarget::GitHubGit {
            endpoint: GitEndpoint::InfoRefs {
                service: GitService::UploadPack
            },
        }]
    );
}

/// The dumb-HTTP object endpoints are not in the allowlist, so they are not
/// routed - the service never sees them and no credential is minted.
#[tokio::test]
async fn a_git_path_outside_the_allowlist_is_not_routed() {
    let service = SpyService::accepting();
    let response = call(
        &service,
        get("/git/objects/ab/cdef0123456789", Some("Bearer session")),
    )
    .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(service.targets().is_empty());
}

#[tokio::test]
async fn maps_each_refusal_to_the_status_that_tells_the_agent_what_to_do() {
    for (error, expected) in [
        (
            EgressError::Unauthenticated("unknown session token"),
            StatusCode::UNAUTHORIZED,
        ),
        (EgressError::SessionClosed, StatusCode::UNAUTHORIZED),
        (
            EgressError::RepoUnavailable(RepoSlug::parse("other", "repo").expect("slug")),
            StatusCode::FORBIDDEN,
        ),
        (
            EgressError::MethodNotAllowed(Method::PUT),
            StatusCode::METHOD_NOT_ALLOWED,
        ),
        (
            EgressError::Upstream(rootcause::report!("nope")),
            StatusCode::BAD_GATEWAY,
        ),
        (EgressError::RequestTooLarge, StatusCode::PAYLOAD_TOO_LARGE),
        (
            EgressError::GitNotApproved("not approved"),
            StatusCode::FORBIDDEN,
        ),
        (
            EgressError::UnknownCustomServer(CustomMcpServerKey::for_url("https://x.example")),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let service = SpyService::refusing(error);
        let response = call(&service, get("/mcp/datadog", Some("Bearer session"))).await;
        assert_eq!(response.status(), expected);
    }
}

/// The sandbox runs model-authored code, so a response body is something the
/// model reads. An upstream or transport failure whose `Display` quotes the
/// request it failed on would be quoting a request we had just stamped a
/// credential onto.
#[tokio::test]
async fn an_error_body_never_carries_internal_detail() {
    let service = SpyService::refusing(EgressError::Upstream(rootcause::report!(
        "POST https://mcp.example.com/mcp failed: authorization: Bearer dd-oauth-token"
    )));
    let response = call(&service, get("/mcp/datadog", Some("Bearer session"))).await;

    let body = body_text(response).await;
    assert!(!body.contains("dd-oauth-token"), "{body}");
    assert!(!body.contains("mcp.example.com"), "{body}");
    assert_eq!(body, "The upstream could not be reached.");
}

/// git makes its first request bare and only consults its credential helper
/// once the server asks for authentication. Asking is this header: without it
/// libcurl has no auth scheme to choose, so git never sends the token it
/// already holds and the clone dies as "Authentication failed".
#[tokio::test]
async fn an_unauthenticated_git_request_is_told_to_use_basic() {
    let service = SpyService::accepting();
    let response = call(
        &service,
        get("/git/info/refs?service=git-upload-pack", None),
    )
    .await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        response
            .headers()
            .get(http::header::WWW_AUTHENTICATE)
            .and_then(|value| value.to_str().ok()),
        Some(r#"Basic realm="Macro egress", charset="UTF-8""#)
    );
}

/// Only git needs the challenge. An MCP client sends its bearer token up
/// front, and advertising Basic would invite it to prompt for a password that
/// does not exist.
#[tokio::test]
async fn an_unauthenticated_mcp_request_is_not_told_to_use_basic() {
    let service = SpyService::accepting();
    let response = call(&service, get("/mcp/datadog", None)).await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(
        !response
            .headers()
            .contains_key(http::header::WWW_AUTHENTICATE)
    );
}

/// Answers model calls only, recording the token each one presented.
struct ModelSpy {
    tokens: Mutex<Vec<String>>,
    answer: fn() -> Result<ProxyResponse, EgressError>,
}

impl EgressService for ModelSpy {
    fn serves_models(&self) -> bool {
        true
    }

    async fn proxy(
        &self,
        _token: &SessionToken,
        _target: EgressTarget,
        _request: ProxyRequest,
    ) -> Result<ProxyResponse, EgressError> {
        Err(EgressError::Unroutable("not under test".to_owned()))
    }

    async fn proxy_model(
        &self,
        token: &SessionToken,
        _request: ProxyRequest,
    ) -> Result<ProxyResponse, EgressError> {
        self.tokens
            .lock()
            .expect("lock")
            .push(token.as_str().to_owned());
        (self.answer)()
    }
}

fn model_post(headers: &[(&str, &str)]) -> Request {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(MODEL_MESSAGES_PATH);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder
        .body(Body::from(r#"{"model":"claude-haiku-4-5","max_tokens":5}"#))
        .expect("request")
}

async fn call_model(service: Arc<ModelSpy>, request: Request) -> Response {
    egress_router(EgressRouterState::new(service))
        .oneshot(request)
        .await
        .expect("infallible")
}

fn accepted() -> Result<ProxyResponse, EgressError> {
    let body: ProxyBody = Empty::new().map_err(|never| match never {}).boxed_unsync();
    Ok(http::Response::new(body))
}

/// Status, headers and body of a response, for comparing two answers whole.
async fn answer_of(response: Response) -> (StatusCode, Vec<(String, Vec<u8>)>, Vec<u8>) {
    let status = response.status();
    let mut headers: Vec<(String, Vec<u8>)> = response
        .headers()
        .iter()
        .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec()))
        .collect();
    headers.sort();
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body")
        .to_vec();
    (status, headers, body)
}

/// Off (no metered models), the model route is not mounted: every request
/// to it, whatever its method or credential, answers exactly as a request to
/// a path the listener never served, and reaches no service.
#[tokio::test]
async fn model_route_when_off_answers_exactly_as_an_unknown_path() {
    let service = SpyService::accepting();
    assert!(!service.serves_models());
    for (method, headers) in [
        (
            Method::POST,
            vec![("authorization", "Bearer session-token")],
        ),
        (Method::POST, vec![("x-api-key", "session-token")]),
        (Method::POST, vec![]),
        (Method::GET, vec![("authorization", "Bearer session-token")]),
    ] {
        let request = |uri: &str| {
            let mut builder = Request::builder().method(method.clone()).uri(uri);
            for (name, value) in &headers {
                builder = builder.header(*name, *value);
            }
            builder
                .body(Body::from(r#"{"model":"claude-haiku-4-5","max_tokens":5}"#))
                .expect("request")
        };
        let off = answer_of(call(&service, request(MODEL_MESSAGES_PATH)).await).await;
        let unknown = answer_of(call(&service, request("/no-such-route/v1/messages")).await).await;
        assert_eq!(off, unknown, "{method} {headers:?}");
        assert_eq!(off.0, StatusCode::NOT_FOUND);
    }
    assert!(service.targets().is_empty());
}

#[tokio::test]
async fn model_route_takes_the_session_token_as_bearer_or_api_key() {
    let service = Arc::new(ModelSpy {
        tokens: Mutex::default(),
        answer: accepted,
    });
    let bearer = call_model(
        Arc::clone(&service),
        model_post(&[("authorization", "Bearer from-bearer")]),
    )
    .await;
    assert_eq!(bearer.status(), StatusCode::OK);
    let api_key = call_model(
        Arc::clone(&service),
        model_post(&[("x-api-key", "from-key")]),
    )
    .await;
    assert_eq!(api_key.status(), StatusCode::OK);
    let none = call_model(Arc::clone(&service), model_post(&[])).await;
    assert_eq!(none.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        *service.tokens.lock().expect("lock"),
        ["from-bearer", "from-key"]
    );
}

/// A prompt over the prepaid ceiling is answered as a context overflow in
/// the shapes opencode (status 413) and Claude Code ("prompt is too long",
/// invalid_request_error) both compact on, so the session continues. A plain
/// 400 with text killed the session for good (production, 2026-11-19).
#[tokio::test]
async fn a_prompt_over_the_ceiling_reads_as_a_context_overflow() {
    let service = Arc::new(ModelSpy {
        tokens: Mutex::default(),
        answer: || Err(EgressError::ModelPromptTooLong),
    });
    let response = call_model(service, model_post(&[("x-api-key", "t")])).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        response.headers()[http::header::CONTENT_TYPE],
        "application/json"
    );
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("a body");
    let body: serde_json::Value = serde_json::from_slice(&body).expect("JSON");
    assert_eq!(body["type"], "error");
    assert_eq!(body["error"]["type"], "invalid_request_error");
    let message = body["error"]["message"].as_str().unwrap_or_default();
    assert!(message.starts_with("prompt is too long"), "{message}");
}

#[tokio::test]
async fn model_refusals_answer_with_fixed_statuses() {
    let cases: [(fn() -> Result<ProxyResponse, EgressError>, StatusCode); 4] = [
        (
            || Err(EgressError::ModelUnfunded),
            StatusCode::PAYMENT_REQUIRED,
        ),
        (|| Err(EgressError::ModelNotBillable), StatusCode::FORBIDDEN),
        (
            || Err(EgressError::ModelNotOffered("x".to_owned())),
            StatusCode::BAD_REQUEST,
        ),
        (
            || Err(EgressError::ModelRequestRefused("the body is not JSON")),
            StatusCode::BAD_REQUEST,
        ),
    ];
    for (answer, status) in cases {
        let service = Arc::new(ModelSpy {
            tokens: Mutex::default(),
            answer,
        });
        let response = call_model(service, model_post(&[("x-api-key", "t")])).await;
        assert_eq!(response.status(), status);
    }
}

/// Every model-route failure is Anthropic's error envelope with a plain
/// message and a stable code, never plain text: opencode cannot read plain
/// text, and the person saw only a generic failure.
#[tokio::test]
async fn model_failures_answer_with_the_anthropic_error_envelope() {
    let cases: [(fn() -> Result<ProxyResponse, EgressError>, StatusCode, &str); 4] = [
        (
            || Err(EgressError::ModelUnfunded),
            StatusCode::PAYMENT_REQUIRED,
            "out_of_credit",
        ),
        (
            || Err(EgressError::ModelPromptTooLong),
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_long",
        ),
        (
            || {
                Err(EgressError::Upstream(rootcause::report!(
                    "connection reset"
                )))
            },
            StatusCode::SERVICE_UNAVAILABLE,
            "provider_down",
        ),
        (
            || Err(EgressError::ModelNotBillable),
            StatusCode::FORBIDDEN,
            "not_billable",
        ),
    ];
    for (answer, status, code) in cases {
        let service = Arc::new(ModelSpy {
            tokens: Mutex::default(),
            answer,
        });
        let response = call_model(service, model_post(&[("x-api-key", "t")])).await;
        assert_eq!(response.status(), status, "{code}");
        assert_eq!(
            response.headers()[http::header::CONTENT_TYPE],
            "application/json"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("a body");
        let body: serde_json::Value = serde_json::from_slice(&body).expect("JSON");
        assert_eq!(body["type"], "error", "{code}");
        assert_eq!(body["error"]["code"], code);
        assert!(
            body["error"]["message"]
                .as_str()
                .is_some_and(|message| !message.is_empty())
        );
        if code == "out_of_credit" {
            assert_eq!(
                body["error"]["message"],
                "There isn't enough credit left for this request. Add credits, or pick a less expensive model."
            );
        }
    }
}
