//! Headers that name an identity or a key to our own services never leave
//! with a sandbox's request, checked on what an upstream actually receives.

use super::*;
use crate::outbound::actor_mcp::HttpActorMcpTransport;
use crate::outbound::forwarder::ReqwestForwarder;
use mcp_client::outbound::guarded_http::AddressPolicy;
use rmcp::{
    ServerHandler,
    model::{ServerCapabilities, ServerConfig},
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};

/// The edge's own strip list, plus the API key Macro's MCP server honours
/// ahead of a bearer.
const INTERNAL_HEADERS: [&str; 7] = [
    "x-macro-user-api-key",
    "x-internal-auth-key",
    "x-internal-macro-user-id",
    "x-internal-macro-organization-id",
    "x-internal-fusionauth-user-id",
    "x-document-storage-service-auth-key",
    "x-document-storage-service-user-id",
];

/// A header with no meaning to anyone, to show a caller's headers are seen.
const BENIGN_HEADER: &str = "x-benign";

const PING: &str = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
const TOOLS_LIST: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;

#[derive(Clone)]
struct NoTools;

impl ServerHandler for NoTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}

type Seen = Arc<Mutex<Vec<HeaderMap>>>;

/// An upstream on loopback that keeps the headers of every request it
/// receives: `/plain` answers anything, `/mcp` speaks MCP.
async fn serve() -> (u16, Seen) {
    let seen = Seen::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut config = StreamableHttpServerConfig::default();
    config.json_response = true;
    let recorder = Arc::clone(&seen);
    let router = axum::Router::new()
        .route("/plain", axum::routing::any(|| async { "reached" }))
        .nest_service(
            "/mcp",
            StreamableHttpService::new(
                || Ok(NoTools),
                Arc::new(LocalSessionManager::default()),
                config,
            ),
        )
        .layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let recorder = Arc::clone(&recorder);
                async move {
                    recorder
                        .lock()
                        .expect("lock")
                        .push(request.headers().clone());
                    next.run(request).await
                }
            },
        ));
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (port, seen)
}

/// Resolves every destination to the loopback upstream.
struct Loopback(Url);

impl McpCredentials for Loopback {
    async fn resolve(
        &self,
        _owner: &MacroUserIdStr<'static>,
        _agent: BotId,
        _session: uuid::Uuid,
        _destination: &McpDestination,
    ) -> Result<McpResolution, EgressError> {
        Ok(McpResolution::Connected(
            UpstreamCall::bearer_over_local_cleartext(
                self.0.clone(),
                BearerToken::new("upstream-token"),
            ),
        ))
    }
}

/// A request carrying every internal header and the benign one.
fn loaded(body: &str) -> ProxyRequest {
    let mut request = json_request(body);
    for name in INTERNAL_HEADERS.into_iter().chain([BENIGN_HEADER]) {
        request.headers_mut().insert(
            HeaderName::from_static(name),
            HeaderValue::from_static("from-the-sandbox"),
        );
    }
    request
}

/// Send `body` to `target` through real transports, every destination
/// resolving to `path` on the loopback upstream, and return the headers of
/// each request the upstream received.
async fn received(target: EgressTarget, path: &str, body: &str) -> Vec<HeaderMap> {
    let (port, seen) = serve().await;
    let upstream = Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap();
    // Any address, so the loopback upstream is reachable on every route:
    // this is about headers, not about which addresses a route may reach.
    let service = EgressServiceImpl::new(
        StubSessions::granting(),
        Loopback(upstream),
        SpyGithubTokens::default(),
        ReqwestForwarder::new(AddressPolicy::AnyAddress).unwrap(),
    )
    .with_actor_mcp(Arc::new(
        HttpActorMcpTransport::new(AddressPolicy::AnyAddress).unwrap(),
    ));
    service
        .proxy(&SessionToken::new("token"), target, loaded(body))
        .await
        .expect("reached the upstream");
    let seen = seen.lock().expect("lock").clone();
    assert!(!seen.is_empty(), "the upstream received nothing");
    seen
}

fn assert_no_internal_headers(requests: &[HeaderMap]) {
    for headers in requests {
        for name in INTERNAL_HEADERS {
            assert!(!headers.contains_key(name), "{name} reached the upstream");
        }
    }
    // The capture does see headers: the credential stamped for the owner.
    assert!(requests.iter().any(|headers| {
        headers
            .get(AUTHORIZATION)
            .is_some_and(|value| value == "Bearer upstream-token")
    }));
}

#[tokio::test]
async fn internal_headers_from_a_sandbox_are_dropped_on_the_forward_path() {
    for target in [EgressTarget::McpServer(McpDestination::Macro), datadog()] {
        let requests = received(target, "/plain", PING).await;
        assert_eq!(requests.len(), 1);
        assert_no_internal_headers(&requests);
        // Anything else the caller sent still passes.
        assert_eq!(requests[0][BENIGN_HEADER], "from-the-sandbox");
    }
}

#[tokio::test]
async fn internal_headers_from_a_sandbox_are_dropped_on_the_actor_path() {
    for target in [EgressTarget::McpServer(McpDestination::Macro), datadog()] {
        let requests = received(target, "/mcp", TOOLS_LIST).await;
        assert_no_internal_headers(&requests);
        // The actor transport builds its own requests: no caller header at all.
        assert!(
            requests
                .iter()
                .all(|headers| !headers.contains_key(BENIGN_HEADER))
        );
    }
}
