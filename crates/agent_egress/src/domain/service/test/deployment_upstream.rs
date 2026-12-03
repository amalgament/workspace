//! Which transport reaches which upstream, over real sockets: the
//! deployment's own upstreams may sit on a private address, and a server a
//! person or an integration supplied may not, wherever it points.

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
use std::sync::atomic::{AtomicUsize, Ordering};

const PING: &str = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
const TOOLS_LIST: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
const REFUSED: &str = "not a public address";

#[derive(Clone)]
struct NoTools;

impl ServerHandler for NoTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}

/// A server on loopback, standing in for one on a private network: `/plain`
/// answers any request and `/mcp` speaks MCP. The counter rises once per
/// plain request and once per MCP session opened.
async fn serve() -> (u16, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut config = StreamableHttpServerConfig::default();
    config.json_response = true;
    let plain_hits = Arc::clone(&hits);
    let mcp_hits = Arc::clone(&hits);
    let router = axum::Router::new()
        .route(
            "/plain",
            axum::routing::any(move || {
                plain_hits.fetch_add(1, Ordering::SeqCst);
                async { "reached" }
            }),
        )
        .nest_service(
            "/mcp",
            StreamableHttpService::new(
                move || {
                    mcp_hits.fetch_add(1, Ordering::SeqCst);
                    Ok(NoTools)
                },
                Arc::new(LocalSessionManager::default()),
                config,
            ),
        );
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (port, hits)
}

fn url(port: u16, path: &str) -> Url {
    Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap()
}

/// Resolves every destination, whatever its kind, to the one upstream: the
/// worst case, where a custom server's row or a connected app's endpoint
/// names the very address the deployment's own server is on. Cleartext so
/// the loopback server needs no certificate; the production constructors
/// refuse an http URL for a custom server before this question arises.
struct SameUpstream(Url);

impl McpCredentials for SameUpstream {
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

type Service = EgressServiceImpl<StubSessions, SameUpstream, SpyGithubTokens, ReqwestForwarder>;

/// The transports of a deployed environment: public addresses only.
fn guarded(upstream: &Url) -> Service {
    EgressServiceImpl::new(
        StubSessions::granting(),
        SameUpstream(upstream.clone()),
        SpyGithubTokens::default(),
        ReqwestForwarder::new(AddressPolicy::PublicOnly).unwrap(),
    )
    .with_actor_mcp(Arc::new(
        HttpActorMcpTransport::new(AddressPolicy::PublicOnly).unwrap(),
    ))
}

/// The same, plus the deployment's own transports, with Macro's MCP server
/// configured at `macro_mcp`.
fn deployed(upstream: &Url, macro_mcp: &Url) -> Service {
    guarded(upstream).with_deployment_upstreams(
        macro_mcp.clone(),
        ReqwestForwarder::new(AddressPolicy::AnyAddress).unwrap(),
        Arc::new(HttpActorMcpTransport::new(AddressPolicy::AnyAddress).unwrap()),
    )
}

async fn send(
    service: &Service,
    destination: McpDestination,
    body: &str,
) -> Result<ProxyResponse, EgressError> {
    service
        .proxy(
            &SessionToken::new("token"),
            EgressTarget::McpServer(destination),
            json_request(body),
        )
        .await
}

fn destination(target: EgressTarget) -> McpDestination {
    match target {
        EgressTarget::McpServer(destination) => destination,
        EgressTarget::GitHubGit { .. } => unreachable!("an MCP target"),
    }
}

#[tokio::test]
async fn macros_own_server_on_a_private_address_is_reached_on_both_paths() {
    let (port, hits) = serve().await;

    // The forward path: anything but a tool listing or a tool call.
    let plain = url(port, "/plain");
    let response = send(&deployed(&plain, &plain), McpDestination::Macro, PING)
        .await
        .expect("forwarded");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // The actor path: a tool listing opens its own MCP session.
    let mcp = url(port, "/mcp");
    let response = send(&deployed(&mcp, &mcp), McpDestination::Macro, TOOLS_LIST)
        .await
        .expect("listed");
    assert!(body_json(response).await["result"]["tools"].is_array());
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_server_somebody_supplied_is_refused_at_that_same_address_on_both_paths() {
    let (port, hits) = serve().await;

    for target in [wiki(), datadog()] {
        let destination = destination(target);

        // Even when its URL is the one configured for Macro's own server.
        let plain = url(port, "/plain");
        let error = send(&deployed(&plain, &plain), destination.clone(), PING)
            .await
            .unwrap_err();
        assert!(error.to_string().contains(REFUSED), "{error}");

        let mcp = url(port, "/mcp");
        let error = send(&deployed(&mcp, &mcp), destination.clone(), TOOLS_LIST)
            .await
            .unwrap_err();
        assert!(error.to_string().contains(REFUSED), "{error}");

        // A name that resolves there is refused when it resolves.
        let named = Url::parse(&format!("http://localhost:{port}/plain")).unwrap();
        assert!(
            send(&deployed(&named, &named), destination, PING)
                .await
                .is_err()
        );
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_preview_gateway_follows_the_rule_for_macros_own_server() {
    let (port, hits) = serve().await;
    let plain = url(port, "/plain");
    let elsewhere = Url::parse("https://mcp.example.com/mcp").unwrap();

    let service = deployed(&elsewhere, &elsewhere)
        .with_preview_mcp(plain.clone(), true)
        .unwrap();
    let response = send(&service, McpDestination::Preview, PING)
        .await
        .expect("forwarded");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // Without the deployment's transports it is held to public addresses.
    let service = guarded(&elsewhere).with_preview_mcp(plain, true).unwrap();
    let error = send(&service, McpDestination::Preview, PING)
        .await
        .unwrap_err();
    assert!(error.to_string().contains(REFUSED), "{error}");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn macros_own_server_stays_guarded_unless_the_deployment_says_where_it_is() {
    let (port, hits) = serve().await;
    let plain = url(port, "/plain");
    let mcp = url(port, "/mcp");
    let configured = Url::parse("https://mcp.example.com/mcp").unwrap();

    for (service, body) in [
        // No deployment transports at all.
        (guarded(&plain), PING),
        (guarded(&mcp), TOOLS_LIST),
        // The resolver answered with a URL other than the configured one.
        (deployed(&plain, &configured), PING),
        (deployed(&mcp, &configured), TOOLS_LIST),
    ] {
        let error = send(&service, McpDestination::Macro, body)
            .await
            .unwrap_err();
        assert!(error.to_string().contains(REFUSED), "{error}");
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

/// Approves every held call at once by running the hold's own closure,
/// counting the holds so a test can tell the call went that way.
#[derive(Default)]
struct RunHeld(AtomicUsize);

impl OwnerApprovals for RunHeld {
    async fn hold(&self, call: HeldCall) -> Result<ProxyResponse, EgressError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        (call.forward)(call.request).await
    }

    async fn withdraw(
        &self,
        _session: AgentSessionId,
        _request_id: &serde_json::Value,
    ) -> Result<(), EgressError> {
        Ok(())
    }

    async fn hold_in_process(
        &self,
        _call: crate::domain::approval::InProcessCall,
    ) -> Result<agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus, EgressError>
    {
        Ok(agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus::Approved)
    }

    async fn ask_for_program(
        &self,
        _call: crate::domain::approval::InProcessCall,
        _key: serde_json::Value,
    ) -> Result<crate::domain::approval::ProgramAsk, EgressError> {
        Ok(crate::domain::approval::ProgramAsk::Approved)
    }
}

/// A call spending the owner's access in a turn somebody else prompted.
const HELD_CALL: &str = r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"ListEmails","arguments":{"acting_as":"owner"}}}"#;

/// Send [`HELD_CALL`] through a deployed service whose every destination
/// resolves to `upstream`, in a turn the owner did not prompt. Returns the
/// answer and how many calls were held.
async fn send_held(
    upstream: &Url,
    destination: McpDestination,
) -> (Result<ProxyResponse, EgressError>, usize) {
    let mut service = deployed(upstream, upstream);
    service.sessions = Arc::new(prompted_by(Some(asker())));
    let service = service.with_owner_approvals(RunHeld::default());
    let answer = service
        .proxy(
            &SessionToken::new("token"),
            EgressTarget::McpServer(destination),
            json_request(HELD_CALL),
        )
        .await;
    (answer, service.approvals.0.load(Ordering::SeqCst))
}

#[tokio::test]
async fn a_held_call_is_sent_by_the_transport_chosen_for_its_destination() {
    let (port, hits) = serve().await;
    let plain = url(port, "/plain");

    // Macro's own server: the hold's closure reaches the configured URL.
    let (answer, held) = send_held(&plain, McpDestination::Macro).await;
    assert_eq!(held, 1);
    assert_eq!(answer.expect("forwarded").status(), StatusCode::OK);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // A server somebody supplied, at that same URL: held, then refused.
    for target in [wiki(), datadog()] {
        let (answer, held) = send_held(&plain, destination(target)).await;
        assert_eq!(held, 1);
        let error = answer.unwrap_err();
        assert!(error.to_string().contains(REFUSED), "{error}");
    }
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

/// A loopback server that keeps the path and query of every request:
/// `/away` redirects to `/plain`, everything else answers.
async fn serve_recording() -> (u16, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let recorder = Arc::clone(&seen);
    let router = axum::Router::new().fallback(move |uri: http::Uri| {
        recorder.lock().expect("lock").push(uri.to_string());
        async move {
            use axum::response::IntoResponse;
            if uri.path() == "/away" {
                (StatusCode::FOUND, [("location", "/plain")]).into_response()
            } else {
                "reached".into_response()
            }
        }
    });
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (port, seen)
}

#[tokio::test]
async fn the_callers_path_and_query_never_reach_the_deployments_upstream() {
    let (port, seen) = serve_recording().await;
    let plain = url(port, "/plain");
    let mut request = json_request(PING);
    *request.uri_mut() = "/mcp-macro/anything?x=1".parse().unwrap();

    let response = deployed(&plain, &plain)
        .proxy(
            &SessionToken::new("token"),
            EgressTarget::McpServer(McpDestination::Macro),
            request,
        )
        .await
        .expect("forwarded");

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(*seen.lock().expect("lock"), ["/plain"]);
}

#[tokio::test]
async fn a_redirect_from_the_deployments_upstream_is_not_followed() {
    let (port, seen) = serve_recording().await;
    let away = url(port, "/away");

    let response = send(&deployed(&away, &away), McpDestination::Macro, PING)
        .await
        .expect("answered");

    // The redirect is the caller's answer; nothing was sent where it points.
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(*seen.lock().expect("lock"), ["/away"]);
}

#[tokio::test]
async fn a_server_somebody_supplied_is_refused_with_the_preview_gateway_at_that_address() {
    let (port, hits) = serve().await;

    for target in [wiki(), datadog()] {
        let destination = destination(target);
        for (path, body) in [("/plain", PING), ("/mcp", TOOLS_LIST)] {
            // Both of the deployment's upstreams are configured at the very
            // URL the supplied server resolves to.
            let upstream = url(port, path);
            let service = deployed(&upstream, &upstream)
                .with_preview_mcp(upstream.clone(), true)
                .unwrap();
            let error = send(&service, destination.clone(), body)
                .await
                .unwrap_err();
            assert!(error.to_string().contains(REFUSED), "{error}");
        }
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}
