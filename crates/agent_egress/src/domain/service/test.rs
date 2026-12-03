use super::*;
use crate::domain::model::{
    AgentSessionId, BearerToken, CustomMcpServerKey, GitEndpoint, GitService, McpDestination,
    McpServerListing, McpServerSlug, ProxyBody, RepoSlug, SessionGrant, SessionOrigin,
    UpstreamCall, UpstreamCredential,
};
use bot_id::BotId;
use http::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue};
use http::{Method, StatusCode};
use http_body_util::{BodyExt, Empty, Full};
use macro_user_id::user_id::MacroUserIdStr;
use std::sync::Mutex;
use url::Url;

fn owner() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email("owner@macro.com").expect("a valid user id")
}

fn empty_body() -> ProxyBody {
    Empty::new().map_err(|never| match never {}).boxed_unsync()
}

fn header_map(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in pairs {
        headers.append(
            HeaderName::from_bytes(name.as_bytes()).expect("header name"),
            HeaderValue::from_str(value).expect("header value"),
        );
    }
    headers
}

fn names(headers: &HeaderMap) -> Vec<&str> {
    headers.keys().map(HeaderName::as_str).collect()
}

fn session_repo() -> RepoSlug {
    RepoSlug::parse("macro", "wolf").expect("slug")
}

/// Verifies whatever token it is given, unless built to refuse.
struct StubSessions(Result<SessionGrant, ()>);

impl StubSessions {
    fn granting() -> Self {
        Self::granting_with(Vec::new())
    }

    /// A grant whose session was opened by an agent that listed `servers`.
    fn granting_with(servers: Vec<McpServerListing>) -> Self {
        Self(Ok(SessionGrant {
            session: AgentSessionId::new(),
            owner: owner(),
            agent: BotId::TEST_A,
            repo: Some(session_repo()),
            code_project: None,
            mcp_servers: servers,
            prompter: None,
            billing: agent_session::domain::model::SessionBilling::Billable,
            origin: SessionOrigin::Other,
            unattended: false,
        }))
    }

    fn refusing() -> Self {
        Self(Err(()))
    }
}

impl SessionAuthority for StubSessions {
    async fn authorize(&self, _token: &SessionToken) -> Result<SessionGrant, EgressError> {
        self.0
            .clone()
            .map_err(|()| EgressError::Unauthenticated("unknown session token"))
    }

    async fn authorize_session(
        &self,
        _session: AgentSessionId,
    ) -> Result<SessionGrant, EgressError> {
        self.0
            .clone()
            .map_err(|()| EgressError::Unauthenticated("unknown session"))
    }
}

/// How the spy answers a slug it is asked about.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Knowledge {
    /// The owner holds an enabled grant.
    Connected,
    /// Addressable for the owner, but no grant behind it.
    Unconnected,
    /// Connected once; the grant has since died. Answered bare, with the
    /// owner's name for the server, the way the custom adapter reports one.
    Disconnected,
    /// A server the owner added without an account: connected, dialed bare.
    Anonymous,
    /// Nothing to address at all.
    Unknown,
}

/// Records who it was asked about, and answers with a fixed upstream.
struct SpyCredentials {
    asked: Mutex<Vec<(String, String)>>,
    /// The agent each resolution was attributed to.
    agents: Mutex<Vec<BotId>>,
    known: Knowledge,
    url: String,
    scope: HeaderMap,
}

impl SpyCredentials {
    fn knowing() -> Self {
        Self::at("https://mcp.example.com/mcp")
    }

    /// A server whose stored URL is whatever the owner typed in.
    fn at(url: &str) -> Self {
        Self {
            asked: Mutex::default(),
            agents: Mutex::default(),
            known: Knowledge::Connected,
            url: url.to_owned(),
            scope: HeaderMap::new(),
        }
    }

    /// An app the owner has not connected, the way the Pipedream adapter
    /// reports one: addressable, with the owner's scoping, but no grant.
    fn unconnected() -> Self {
        Self {
            known: Knowledge::Unconnected,
            ..Self::scoped(&[
                ("x-pd-external-user-id", "owner"),
                ("x-pd-app-slug", "datadog"),
            ])
        }
    }

    /// A resolution that scopes its credential with extra headers, the way
    /// the Pipedream adapter does.
    fn scoped(scope: &[(&str, &str)]) -> Self {
        let mut headers = HeaderMap::new();
        for (name, value) in scope {
            headers.insert(
                HeaderName::from_bytes(name.as_bytes()).expect("a header name"),
                HeaderValue::from_str(value).expect("a header value"),
            );
        }
        Self {
            scope: headers,
            ..Self::knowing()
        }
    }

    /// A custom server whose grant has died.
    fn disconnected() -> Self {
        Self {
            known: Knowledge::Disconnected,
            ..Self::at(WIKI)
        }
    }

    /// A custom server the owner added without connecting an account.
    fn anonymous() -> Self {
        Self {
            known: Knowledge::Anonymous,
            ..Self::at(WIKI)
        }
    }

    fn empty() -> Self {
        Self {
            asked: Mutex::default(),
            agents: Mutex::default(),
            known: Knowledge::Unknown,
            url: String::new(),
            scope: HeaderMap::new(),
        }
    }
}

/// The URL of the owner's one custom server in these tests.
const WIKI: &str = "https://wiki.example.com/mcp";

impl McpCredentials for SpyCredentials {
    async fn resolve(
        &self,
        owner: &MacroUserIdStr<'static>,
        agent: BotId,
        _session: uuid::Uuid,
        destination: &McpDestination,
    ) -> Result<McpResolution, EgressError> {
        self.agents.lock().expect("lock").push(agent);
        let slug = match destination {
            McpDestination::Connected(slug) => slug.clone(),
            McpDestination::Preview => unreachable!("preview must never resolve owner credentials"),
            McpDestination::Macro => McpServerSlug::parse("macro").expect("slug"),
            // Recorded under a fixed name: the key is a digest, and the
            // tests only care that the custom destination was resolved.
            McpDestination::Custom(_) => McpServerSlug::parse("custom").expect("slug"),
            McpDestination::Shared(_) => unreachable!("a shared server never resolves here"),
        };
        self.asked
            .lock()
            .expect("lock")
            .push((owner.to_string(), slug.to_string()));

        if self.known == Knowledge::Unknown {
            return Err(EgressError::UnknownServer(slug.clone()));
        }

        let url = Url::parse(&self.url).expect("url");
        if self.known == Knowledge::Anonymous {
            return Ok(McpResolution::Connected(UpstreamCall::anonymous(url)?));
        }
        if self.known == Knowledge::Disconnected {
            return Ok(McpResolution::Disconnected {
                call: UpstreamCall::anonymous(url)?,
                name: "Team wiki".to_owned(),
            });
        }

        let call = UpstreamCall::bearer(url, BearerToken::new("upstream-token"))?
            .scoped_by(self.scope.clone());
        Ok(match self.known {
            Knowledge::Connected => McpResolution::Connected(call),
            Knowledge::Unconnected => McpResolution::Unconnected(call),
            Knowledge::Disconnected | Knowledge::Anonymous | Knowledge::Unknown => {
                unreachable!("returned above")
            }
        })
    }
}

/// Records which repository it was asked to mint for.
struct SpyGithubTokens {
    asked: Mutex<Vec<(String, String)>>,
    url: String,
}

impl Default for SpyGithubTokens {
    fn default() -> Self {
        Self::at("https://github.com/macro/wolf.git/")
    }
}

impl SpyGithubTokens {
    /// A minting adapter that answers with whatever base it was built with,
    /// including one it has no business answering with.
    fn at(url: &str) -> Self {
        Self {
            asked: Mutex::default(),
            url: url.to_owned(),
        }
    }
}

impl GithubTokens for SpyGithubTokens {
    async fn resolve(
        &self,
        owner: &MacroUserIdStr<'static>,
        repo: &RepoSlug,
    ) -> Result<UpstreamCall, EgressError> {
        self.asked
            .lock()
            .expect("lock")
            .push((owner.to_string(), repo.to_string()));

        UpstreamCall::basic(
            Url::parse(&self.url).expect("url"),
            "x-access-token",
            "ghs-installation-token",
        )
    }
}

/// Records the request it was handed, and answers with a fixed response.
struct SpyForwarder {
    seen: Mutex<Option<http::request::Parts>>,
    response_headers: HeaderMap,
}

impl SpyForwarder {
    fn answering(response_headers: &[(&str, &str)]) -> Self {
        Self {
            seen: Mutex::default(),
            response_headers: header_map(response_headers),
        }
    }

    fn was_called(&self) -> bool {
        self.seen.lock().expect("lock").is_some()
    }

    fn forwarded<T>(&self, read: impl Fn(&http::request::Parts) -> T) -> T {
        read(
            self.seen
                .lock()
                .expect("lock")
                .as_ref()
                .expect("forwarder was called"),
        )
    }
}

impl Forwarder for SpyForwarder {
    async fn forward(&self, request: ProxyRequest) -> Result<ProxyResponse, EgressError> {
        let (parts, _body) = request.into_parts();
        *self.seen.lock().expect("lock") = Some(parts);

        let mut response = http::Response::new(empty_body());
        *response.status_mut() = StatusCode::ACCEPTED;
        *response.headers_mut() = self.response_headers.clone();
        Ok(response)
    }
}

fn request(method: Method, header_pairs: &[(&str, &str)]) -> ProxyRequest {
    let mut request = http::Request::new(empty_body());
    *request.method_mut() = method;
    *request.headers_mut() = header_map(header_pairs);
    request
}

fn json_request(body: &str) -> ProxyRequest {
    let mut request = http::Request::new(
        Full::new(bytes::Bytes::from(body.to_owned()))
            .map_err(|never| match never {})
            .boxed_unsync(),
    );
    *request.method_mut() = Method::POST;
    request
}

fn listing(slug: &str, name: &str) -> McpServerListing {
    McpServerListing {
        slug: McpServerSlug::parse(slug).expect("slug"),
        name: name.to_owned(),
    }
}

fn selected(listings: &[(&str, &str)]) -> Vec<McpServerListing> {
    listings
        .iter()
        .map(|(slug, name)| listing(slug, name))
        .collect()
}

async fn body_json(response: ProxyResponse) -> serde_json::Value {
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    serde_json::from_slice(&bytes).expect("json body")
}

/// An app the owner has not connected is still addressed for them: the
/// handshake and listing go through whether or not the agent named the app,
/// since every valid slug resolves against the owner's own connections.
#[tokio::test]
async fn an_unconnected_app_is_forwarded_even_when_the_agent_did_not_list_it() {
    let service = EgressServiceImpl::new(
        StubSessions::granting(),
        SpyCredentials::unconnected(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    let response = service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#),
        )
        .await
        .expect("forwarded");

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert!(service.forward.was_called());
}

/// With no name from the agent, the refusal calls the app by its slug made
/// readable, so the person sees "Google Sheets" rather than "google_sheets".
#[tokio::test]
async fn an_unlisted_unconnected_app_is_named_from_its_slug() {
    let service = EgressServiceImpl::new(
        StubSessions::granting(),
        SpyCredentials::unconnected(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );
    let sheets = EgressTarget::McpServer(McpDestination::Connected(
        McpServerSlug::parse("google_sheets").expect("slug"),
    ));

    let response = service
        .proxy(
            &SessionToken::new("token"),
            sheets,
            json_request(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call"}"#),
        )
        .await
        .expect("answered");

    let body = body_json(response).await;
    let text = body["result"]["content"][0]["text"]
        .as_str()
        .expect("a text content block");
    assert!(text.contains("Google Sheets is not connected"), "{text}");
    assert!(
        text.contains(
            r#"<m-connect-app>{"appSlug":"google_sheets","name":"Google Sheets"}</m-connect-app>"#
        ),
        "{text}"
    );
}

/// A listed app the owner has connected proxies exactly like before.
#[tokio::test]
async fn a_listed_connected_app_is_forwarded() {
    let service = EgressServiceImpl::new(
        StubSessions::granting_with(selected(&[("datadog", "Datadog")])),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    let response = service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call"}"#),
        )
        .await
        .expect("proxied");

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert!(service.forward.was_called());
}

/// A `tools/call` to an app the owner has not connected is answered by the
/// proxy as the tool's own result, under the name the agent gave the app: the
/// model reads that the app is not connected and how to get it connected,
/// and nothing reaches the upstream.
#[tokio::test]
async fn a_tools_call_to_an_unconnected_app_is_answered_locally() {
    let service = EgressServiceImpl::new(
        StubSessions::granting_with(selected(&[("datadog", "Datadog")])),
        SpyCredentials::unconnected(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    let response = service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(
                r#"{"jsonrpc":"2.0","id":"call-7","method":"tools/call","params":{"name":"list_monitors","arguments":{"secret":"do-not-echo"}}}"#,
            ),
        )
        .await
        .expect("answered");

    assert!(!service.forward.was_called());
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[http::header::CONTENT_TYPE],
        "application/json"
    );
    let body = body_json(response).await;
    assert_eq!(body["jsonrpc"], "2.0");
    assert_eq!(body["id"], "call-7");
    assert_eq!(body["result"]["isError"], true);
    let text = body["result"]["content"][0]["text"]
        .as_str()
        .expect("a text content block");
    assert!(text.contains("Datadog is not connected"), "{text}");
    assert!(
        text.contains(r#"<m-connect-app>{"appSlug":"datadog","name":"Datadog"}</m-connect-app>"#),
        "{text}"
    );
    assert!(
        text.contains("let you know once they have connected Datadog"),
        "{text}"
    );
    assert!(!text.contains("do-not-echo"), "{text}");
    assert!(!text.contains("list_monitors"), "{text}");
}

/// Everything but `tools/call` goes through for an unconnected app,
/// addressed for the owner, so the client's handshake and tool listing work
/// from the first turn; the body it read is put back intact.
#[tokio::test]
async fn the_handshake_and_listing_of_an_unconnected_app_are_forwarded() {
    for (method, body) in [
        (
            Method::POST,
            Some(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#),
        ),
        (
            Method::POST,
            Some(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#),
        ),
        (
            Method::POST,
            Some(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
        ),
        (Method::GET, None),
        (Method::DELETE, None),
    ] {
        let service = EgressServiceImpl::new(
            StubSessions::granting_with(selected(&[("datadog", "Datadog")])),
            SpyCredentials::unconnected(),
            SpyGithubTokens::default(),
            SpyForwarder::answering(&[]),
        );
        let request = match body {
            Some(body) => json_request(body),
            None => request(method.clone(), &[]),
        };

        let response = service
            .proxy(&SessionToken::new("token"), datadog(), request)
            .await
            .expect("forwarded");

        assert_eq!(response.status(), StatusCode::ACCEPTED, "{method} {body:?}");
        assert!(service.forward.was_called(), "{method} {body:?}");
        service.forward.forwarded(|parts| {
            assert_eq!(parts.method, method);
            assert_eq!(
                parts
                    .headers
                    .get("x-pd-external-user-id")
                    .map(|value| value.to_str().expect("ascii")),
                Some("owner"),
                "{method} {body:?}: the owner's scoping is stamped on"
            );
        });
    }
}

/// The one path that reads a request body is bounded.
#[tokio::test]
async fn an_oversized_request_to_an_unconnected_app_is_refused() {
    let service = EgressServiceImpl::new(
        StubSessions::granting_with(selected(&[("datadog", "Datadog")])),
        SpyCredentials::unconnected(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );
    let huge = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"pad":"{}"}}}}"#,
        "x".repeat(crate::domain::model::MAX_MCP_REQUEST_BYTES)
    );

    let error = service
        .proxy(&SessionToken::new("token"), datadog(), json_request(&huge))
        .await
        .expect_err("refused");

    assert!(matches!(error, EgressError::RequestTooLarge));
    assert!(!service.forward.was_called());
}

fn datadog() -> EgressTarget {
    EgressTarget::McpServer(McpDestination::Connected(
        McpServerSlug::parse("datadog").expect("slug"),
    ))
}

fn wiki() -> EgressTarget {
    EgressTarget::McpServer(McpDestination::Custom(CustomMcpServerKey::for_url(WIKI)))
}

/// A custom server with a live grant proxies like a connected app: the
/// owner's bearer is stamped on in place of the session token.
#[tokio::test]
async fn a_connected_custom_server_is_forwarded_with_the_owners_bearer() {
    let service = EgressServiceImpl::new(
        StubSessions::granting(),
        SpyCredentials::at(WIKI),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    let response = service
        .proxy(
            &SessionToken::new("session-token"),
            wiki(),
            json_request(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call"}"#),
        )
        .await
        .expect("proxied");

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(
        *service.credentials.asked.lock().expect("lock"),
        [(owner().to_string(), "custom".to_owned())]
    );
    service.forward.forwarded(|parts| {
        assert_eq!(parts.uri.to_string(), WIKI);
        assert_eq!(
            parts
                .headers
                .get_all(AUTHORIZATION)
                .iter()
                .collect::<Vec<_>>(),
            ["Bearer upstream-token"]
        );
    });
}

/// A custom server the owner added without connecting an account is dialed
/// bare - and bare means bare: the session token is stripped and nothing is
/// stamped in its place.
#[tokio::test]
async fn an_anonymous_custom_server_is_forwarded_without_any_authorization() {
    let service = EgressServiceImpl::new(
        StubSessions::granting(),
        SpyCredentials::anonymous(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    let response = service
        .proxy(
            &SessionToken::new("session-token"),
            wiki(),
            {
                // A custom server is sent JSON-RPC only (`custom_methods`).
                let mut listing =
                    json_request(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#);
                let headers = listing.headers_mut();
                headers.insert(
                    "authorization",
                    http::HeaderValue::from_static("Bearer session-token"),
                );
                headers.insert("mcp-session-id", http::HeaderValue::from_static("s1"));
                listing
            },
        )
        .await
        .expect("proxied");

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    service.forward.forwarded(|parts| {
        assert_eq!(parts.uri.to_string(), WIKI);
        assert!(parts.headers.get(AUTHORIZATION).is_none());
        assert_eq!(parts.headers["mcp-session-id"], "s1");
    });
}

/// A `tools/call` to a custom server whose grant has died is answered by the
/// proxy under the owner's own name for the server, telling the model how
/// to get it reconnected; nothing reaches the upstream, and there is no
/// connect chip, since that chip opens the Pipedream catalog.
#[tokio::test]
async fn a_tools_call_to_a_disconnected_custom_server_is_answered_locally() {
    let service = EgressServiceImpl::new(
        StubSessions::granting(),
        SpyCredentials::disconnected(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    let response = service
        .proxy(
            &SessionToken::new("token"),
            wiki(),
            json_request(
                r#"{"jsonrpc":"2.0","id":"call-9","method":"tools/call","params":{"name":"search","arguments":{"secret":"do-not-echo"}}}"#,
            ),
        )
        .await
        .expect("answered");

    assert!(!service.forward.was_called());
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["id"], "call-9");
    assert_eq!(body["result"]["isError"], true);
    let text = body["result"]["content"][0]["text"]
        .as_str()
        .expect("a text content block");
    assert!(text.contains("Team wiki is a custom MCP server"), "{text}");
    assert!(text.contains("Reconnect"), "{text}");
    assert!(!text.contains("m-connect-app"), "{text}");
    assert!(!text.contains("do-not-echo"), "{text}");
}

/// Everything but `tools/call` is forwarded bare for a disconnected custom
/// server, so a server that allows an anonymous handshake still lists its
/// tools and the model gets to see the reconnect answer.
#[tokio::test]
async fn the_handshake_of_a_disconnected_custom_server_is_forwarded_bare() {
    let service = EgressServiceImpl::new(
        StubSessions::granting(),
        SpyCredentials::disconnected(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    let response = service
        .proxy(
            &SessionToken::new("token"),
            wiki(),
            json_request(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#),
        )
        .await
        .expect("forwarded");

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    service.forward.forwarded(|parts| {
        assert_eq!(parts.uri.to_string(), WIKI);
        assert!(parts.headers.get(AUTHORIZATION).is_none());
    });
}

/// The resolver's refusal of a key that names none of the owner's servers
/// passes through, and nothing is forwarded.
#[tokio::test]
async fn an_unknown_custom_server_is_refused() {
    let service = EgressServiceImpl::new(
        StubSessions::granting(),
        SpyCredentials::empty(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    let error = service
        .proxy(
            &SessionToken::new("token"),
            wiki(),
            json_request(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#),
        )
        .await
        .expect_err("refused");

    assert!(matches!(error, EgressError::UnknownServer(_)));
    assert!(!service.forward.was_called());
}

#[tokio::test]
async fn addresses_the_request_at_the_resolved_upstream_and_passes_the_status_back() {
    let service = EgressServiceImpl::new(
        StubSessions::granting(),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    let response = service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            request(Method::POST, &[]),
        )
        .await
        .expect("proxied");

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(
        service.forward.forwarded(|parts| parts.uri.to_string()),
        "https://mcp.example.com/mcp"
    );
}

/// The whole point of the service: the sandbox's credential for us must not
/// reach a third-party server, which would let that server spend this
/// session's egress. What arrives upstream is the owner's credential, and
/// only that.
#[tokio::test]
async fn replaces_the_sandboxs_token_with_the_owners() {
    let service = EgressServiceImpl::new(
        StubSessions::granting(),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    service
        .proxy(
            &SessionToken::new("session-token"),
            datadog(),
            request(
                Method::POST,
                &[
                    ("authorization", "Bearer session-token"),
                    ("mcp-session-id", "abc123"),
                ],
            ),
        )
        .await
        .expect("proxied");

    let stamped = service.forward.forwarded(|parts| {
        parts
            .headers
            .get_all(AUTHORIZATION)
            .iter()
            .map(|value| value.to_str().expect("ascii").to_owned())
            .collect::<Vec<_>>()
    });

    assert_eq!(stamped, ["Bearer upstream-token"], "exactly one credential");
    assert_eq!(
        service.forward.forwarded(|parts| names(&parts.headers)
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()),
        ["mcp-session-id", "authorization"]
    );
}

/// Pipedream reads *whose* connected account to spend off
/// `x-pd-external-user-id`, so those headers are part of the credential: the
/// stamped values must come from resolution, and a sandbox that sends its own
/// must not be able to act as anybody else.
#[tokio::test]
async fn stamps_the_resolved_scope_over_whatever_the_sandbox_claimed() {
    let service = EgressServiceImpl::new(
        StubSessions::granting(),
        SpyCredentials::scoped(&[
            ("x-pd-external-user-id", "the-owner"),
            ("x-pd-app-slug", "datadog"),
        ]),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    service
        .proxy(
            &SessionToken::new("session-token"),
            datadog(),
            request(
                Method::POST,
                &[
                    ("authorization", "Bearer session-token"),
                    // The sandbox claiming to be somebody else, and a scoping
                    // header resolution never stamps at all.
                    ("x-pd-external-user-id", "somebody-else"),
                    ("x-pd-tool-mode", "full-config"),
                ],
            ),
        )
        .await
        .expect("proxied");

    // Sorted, because a `HeaderMap` decides its own iteration order.
    let mut scope = service.forward.forwarded(|parts| {
        parts
            .headers
            .iter()
            .filter(|(name, _)| name.as_str().starts_with("x-pd-"))
            .map(|(name, value)| {
                (
                    name.as_str().to_owned(),
                    value.to_str().expect("ascii").to_owned(),
                )
            })
            .collect::<Vec<_>>()
    });
    scope.sort();

    assert_eq!(
        scope,
        [
            ("x-pd-app-slug".to_owned(), "datadog".to_owned()),
            ("x-pd-external-user-id".to_owned(), "the-owner".to_owned()),
        ],
        "exactly the resolved scope, nothing the sandbox sent"
    );
}

#[tokio::test]
async fn strips_hop_by_hop_headers_from_the_response() {
    let service = EgressServiceImpl::new(
        StubSessions::granting(),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[
            ("mcp-session-id", "abc123"),
            ("set-cookie", "upstream=1"),
            ("transfer-encoding", "chunked"),
        ]),
    );

    let response = service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            request(Method::POST, &[]),
        )
        .await
        .expect("proxied");

    assert_eq!(names(response.headers()), ["mcp-session-id"]);
}

/// Egress is open to every session owner, not only Macro staff: an outside
/// owner's call resolves against their own connections and goes through.
#[tokio::test]
async fn a_session_owned_outside_macro_is_proxied_with_its_owners_credentials() {
    let visitor = MacroUserIdStr::try_from_email("visitor@example.com").expect("a valid user id");
    let service = EgressServiceImpl::new(
        StubSessions(Ok(SessionGrant {
            session: AgentSessionId::new(),
            owner: visitor.clone(),
            agent: BotId::TEST_A,
            repo: None,
            code_project: None,
            mcp_servers: Vec::new(),
            prompter: None,
            billing: agent_session::domain::model::SessionBilling::Billable,
            origin: SessionOrigin::Other,
            unattended: false,
        })),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            request(Method::POST, &[]),
        )
        .await
        .expect("proxied");

    assert_eq!(
        service
            .credentials
            .asked
            .lock()
            .expect("lock")
            .iter()
            .map(|(owner, _)| owner.clone())
            .collect::<Vec<_>>(),
        [visitor.to_string()]
    );
    assert!(service.forward.was_called());
}

/// Resolution reads the owner's connected servers, so an unverified token
/// must not get that far - otherwise a bad token is still an oracle for which
/// servers somebody has connected.
#[tokio::test]
async fn an_unverified_token_never_reaches_credential_resolution() {
    let service = EgressServiceImpl::new(
        StubSessions::refusing(),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    let error = service
        .proxy(
            &SessionToken::new("forged"),
            datadog(),
            request(Method::POST, &[]),
        )
        .await
        .expect_err("refused");

    assert!(matches!(error, EgressError::Unauthenticated(_)));
    assert!(service.credentials.asked.lock().expect("lock").is_empty());
    assert!(!service.forward.was_called());
}

#[tokio::test]
async fn resolves_only_against_the_session_owner() {
    let service = EgressServiceImpl::new(
        StubSessions::granting(),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            request(Method::POST, &[]),
        )
        .await
        .expect("proxied");

    assert_eq!(
        *service.credentials.asked.lock().expect("lock"),
        vec![(owner().to_string(), "datadog".to_owned())]
    );
}

#[tokio::test]
async fn an_unknown_server_is_refused_before_anything_is_forwarded() {
    let service = EgressServiceImpl::new(
        StubSessions::granting(),
        SpyCredentials::empty(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    let error = service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            request(Method::POST, &[]),
        )
        .await
        .expect_err("refused");

    assert!(matches!(error, EgressError::UnknownServer(slug) if slug.as_str() == "datadog"));
    assert!(!service.forward.was_called());
}

/// A verb outside the allowlist is refused before the token is even looked
/// at, so an unsupported method cannot be used to probe anything.
#[tokio::test]
async fn a_disallowed_method_is_refused_up_front() {
    let service = EgressServiceImpl::new(
        StubSessions::granting(),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    let error = service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            request(Method::PUT, &[]),
        )
        .await
        .expect_err("refused");

    assert!(matches!(error, EgressError::MethodNotAllowed(method) if method == Method::PUT));
    assert!(service.credentials.asked.lock().expect("lock").is_empty());
    assert!(!service.forward.was_called());
}

fn git(endpoint: GitEndpoint) -> EgressTarget {
    EgressTarget::GitHubGit { endpoint }
}

/// A grant whose running turn the owner prompted: the turn git is let
/// through in without asking.
fn owners_turn() -> StubSessions {
    prompted_by(Some(owner()))
}

/// The endpoint comes from the allowlist and is appended to whatever the
/// credential adapter addressed, so no adapter can widen the reachable set.
#[tokio::test]
async fn addresses_a_git_request_at_the_repositorys_endpoint() {
    let service = EgressServiceImpl::new(
        owners_turn(),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    service
        .proxy(
            &SessionToken::new("token"),
            git(GitEndpoint::InfoRefs {
                service: GitService::UploadPack,
            }),
            request(Method::GET, &[]),
        )
        .await
        .expect("proxied");

    assert_eq!(
        service.forward.forwarded(|parts| parts.uri.to_string()),
        "https://github.com/macro/wolf.git/info/refs?service=git-upload-pack"
    );
}

/// git talks to us through a credential helper, so the session token arrives
/// as a Basic password. It must still be replaced, not accompanied - and the
/// replacement is the installation token, also as a Basic password.
#[tokio::test]
async fn replaces_the_sandboxs_basic_credential_on_a_git_request() {
    let service = EgressServiceImpl::new(
        owners_turn(),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    service
        .proxy(
            &SessionToken::new("session-token"),
            git(GitEndpoint::UploadPack),
            request(
                Method::POST,
                &[("authorization", "Basic bWFjcm86c2Vzc2lvbi10b2tlbg==")],
            ),
        )
        .await
        .expect("proxied");

    let stamped = service.forward.forwarded(|parts| {
        parts
            .headers
            .get_all(AUTHORIZATION)
            .iter()
            .map(|value| value.to_str().expect("ascii").to_owned())
            .collect::<Vec<_>>()
    });

    assert_eq!(
        stamped,
        [UpstreamCredential::Basic {
            username: "x-access-token".to_owned(),
            secret: "ghs-installation-token".to_owned(),
        }
        .header_value()
        .expect("header value")
        .expect("a credential to stamp")
        .to_str()
        .expect("ascii")],
        "exactly one credential",
    );
}

#[tokio::test]
async fn an_unverified_token_never_reaches_git_token_minting() {
    let service = EgressServiceImpl::new(
        StubSessions::refusing(),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    let error = service
        .proxy(
            &SessionToken::new("forged"),
            git(GitEndpoint::UploadPack),
            request(Method::POST, &[]),
        )
        .await
        .expect_err("refused");

    assert!(matches!(error, EgressError::Unauthenticated(_)));
    assert!(service.tokens.asked.lock().expect("lock").is_empty());
    assert!(!service.forward.was_called());
}

/// The sandbox has no way to name a repository - the git route has no place
/// to put one - so what gets minted is always the grant's.
#[tokio::test]
async fn mints_for_the_grants_repository_and_owner() {
    let service = EgressServiceImpl::new(
        owners_turn(),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    service
        .proxy(
            &SessionToken::new("token"),
            git(GitEndpoint::UploadPack),
            request(Method::POST, &[]),
        )
        .await
        .expect("proxied");

    assert_eq!(
        *service.tokens.asked.lock().expect("lock"),
        vec![(owner().to_string(), "macro/wolf".to_owned())]
    );
    assert!(service.credentials.asked.lock().expect("lock").is_empty());
}

/// `mcp_servers.url` is typed in by a person. A cleartext one would put the
/// owner's OAuth token on the wire for anyone on the path, so it never gets
/// stamped at all.
#[tokio::test]
async fn a_cleartext_mcp_server_never_receives_the_owners_token() {
    let service = EgressServiceImpl::new(
        StubSessions::granting(),
        SpyCredentials::at("http://mcp.example.com/mcp"),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );

    let error = service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            request(Method::POST, &[]),
        )
        .await
        .expect_err("refused");

    assert!(matches!(error, EgressError::InsecureUpstream(_)));
    assert!(!service.forward.was_called());
}

#[tokio::test]
async fn a_cleartext_git_base_is_refused_too() {
    let service = EgressServiceImpl::new(
        owners_turn(),
        SpyCredentials::knowing(),
        SpyGithubTokens::at("http://github.com/macro/wolf.git/"),
        SpyForwarder::answering(&[]),
    );

    let error = service
        .proxy(
            &SessionToken::new("token"),
            git(GitEndpoint::UploadPack),
            request(Method::POST, &[]),
        )
        .await
        .expect_err("refused");

    assert!(matches!(error, EgressError::InsecureUpstream(_)));
    assert!(!service.forward.was_called());
}

#[tokio::test]
async fn a_session_without_a_repository_can_use_mcp_but_cannot_mint_git_credentials() {
    let service = EgressServiceImpl::new(
        StubSessions(Ok(SessionGrant {
            session: AgentSessionId::new(),
            owner: owner(),
            agent: BotId::TEST_A,
            repo: None,
            code_project: None,
            mcp_servers: Vec::new(),
            prompter: None,
            billing: agent_session::domain::model::SessionBilling::Billable,
            origin: SessionOrigin::Other,
            unattended: false,
        })),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );
    for target in [EgressTarget::McpServer(McpDestination::Macro), datadog()] {
        service
            .proxy(
                &SessionToken::new("token"),
                target,
                request(Method::POST, &[]),
            )
            .await
            .expect("MCP does not require a repository");
    }
    let error = service
        .proxy(
            &SessionToken::new("token"),
            git(GitEndpoint::InfoRefs {
                service: GitService::UploadPack,
            }),
            request(Method::GET, &[]),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        EgressError::Unauthenticated("the session has no repository for git access")
    ));
    assert!(service.tokens.asked.lock().expect("lock").is_empty());
}

#[tokio::test]
async fn preview_uses_only_the_authenticated_session_token_at_a_fixed_destination() {
    let service = EgressServiceImpl::new(
        StubSessions::granting(),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    )
    .with_preview_mcp(
        "https://preview-control.example/mcp".parse().unwrap(),
        false,
    )
    .unwrap();
    service
        .proxy(
            &SessionToken::new("session-token"),
            EgressTarget::McpServer(McpDestination::Preview),
            request(Method::POST, &[("authorization", "Bearer attacker-token")]),
        )
        .await
        .unwrap();
    assert_eq!(
        service.forward.forwarded(|parts| parts.uri.to_string()),
        "https://preview-control.example/mcp"
    );
    assert_eq!(
        service
            .forward
            .forwarded(|parts| parts.headers[AUTHORIZATION].to_str().unwrap().to_owned()),
        "Bearer session-token"
    );
    assert!(service.credentials.asked.lock().unwrap().is_empty());
}

fn asker() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email("asker@macro.com").expect("a valid user id")
}

/// A grant whose running turn `prompter` prompted.
fn prompted_by(prompter: Option<MacroUserIdStr<'static>>) -> StubSessions {
    let StubSessions(Ok(mut grant)) =
        StubSessions::granting_with(selected(&[("datadog", "Datadog")]))
    else {
        unreachable!("granting grants");
    };
    grant.prompter = Some(crate::domain::model::TurnPrompter {
        kind: agent_session::domain::model::PrompterKind::User,
        action_id: agent_runtime_protocol::domain::action::AgentActionId::mint(),
        user: prompter,
        client: None,
    });
    StubSessions(Ok(grant))
}

/// Records what it was asked to hold or withdraw, and answers a hold with a
/// marker status so a test can tell the hold answered.
#[derive(Default)]
struct RecordingApprovals {
    held: Mutex<
        Vec<(
            String,
            String,
            crate::domain::approval::ToolsCall,
            http::request::Parts,
        )>,
    >,
    withdrawn: Mutex<Vec<serde_json::Value>>,
    held_in_process: Mutex<Vec<crate::domain::approval::InProcessCall>>,
    /// How an in-process hold is answered; nobody answering expires it.
    answer: Mutex<Option<agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus>>,
    /// The keys programs asked with, in order.
    program_keys: Mutex<Vec<serde_json::Value>>,
    /// How a program's ask is answered; unset leaves it waiting.
    program_answer: Mutex<Option<crate::domain::approval::ProgramAsk>>,
}

impl OwnerApprovals for RecordingApprovals {
    async fn hold(&self, call: HeldCall) -> Result<ProxyResponse, EgressError> {
        let (parts, _body) = call.request.into_parts();
        self.held
            .lock()
            .unwrap()
            .push((call.server_slug, call.server_name, call.call, parts));
        let mut response = http::Response::new(empty_body());
        *response.status_mut() = StatusCode::IM_USED;
        Ok(response)
    }

    async fn withdraw(
        &self,
        _session: AgentSessionId,
        request_id: &serde_json::Value,
    ) -> Result<(), EgressError> {
        self.withdrawn.lock().unwrap().push(request_id.clone());
        Ok(())
    }

    async fn hold_in_process(
        &self,
        call: crate::domain::approval::InProcessCall,
    ) -> Result<agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus, EgressError>
    {
        self.held_in_process.lock().unwrap().push(call);
        Ok(self
            .answer
            .lock()
            .unwrap()
            .unwrap_or(agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus::Expired))
    }

    async fn ask_for_program(
        &self,
        call: crate::domain::approval::InProcessCall,
        key: serde_json::Value,
    ) -> Result<crate::domain::approval::ProgramAsk, EgressError> {
        self.held_in_process.lock().unwrap().push(call);
        self.program_keys.lock().unwrap().push(key);
        Ok(self
            .program_answer
            .lock()
            .unwrap()
            .unwrap_or(crate::domain::approval::ProgramAsk::Waiting))
    }
}

const TOOLS_CALL: &str = r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"list_monitors","arguments":{"q":"x"}}}"#;

fn gated(
    sessions: StubSessions,
    credentials: SpyCredentials,
) -> EgressServiceImpl<
    StubSessions,
    SpyCredentials,
    SpyGithubTokens,
    SpyForwarder,
    RecordingApprovals,
> {
    EgressServiceImpl::new(
        sessions,
        credentials,
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    )
    .with_owner_approvals(RecordingApprovals::default())
}

/// The owner's own turn spends their access without asking anyone.
#[tokio::test]
async fn a_tool_call_in_a_turn_the_owner_prompted_goes_straight_through() {
    let service = gated(prompted_by(Some(owner())), SpyCredentials::knowing());
    let response = service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(TOOLS_CALL),
        )
        .await
        .expect("proxied");
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert!(service.forward.was_called());
    assert!(service.approvals.held.lock().unwrap().is_empty());
}

/// Somebody else's turn holds the call, already addressed and stamped with
/// the owner's credential, and nothing reaches the upstream yet.
#[tokio::test]
async fn a_tool_call_in_a_turn_somebody_else_prompted_is_held_for_the_owner() {
    let service = gated(prompted_by(Some(asker())), SpyCredentials::knowing());
    let response = service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(TOOLS_CALL),
        )
        .await
        .expect("held");
    assert_eq!(response.status(), StatusCode::IM_USED, "the hold answered");
    assert!(!service.forward.was_called());

    let held = service.approvals.held.lock().unwrap();
    let [(slug, name, call, parts)] = held.as_slice() else {
        panic!("one call was held");
    };
    assert_eq!((slug.as_str(), name.as_str()), ("datadog", "Datadog"));
    assert_eq!(call.name, "list_monitors");
    assert_eq!(call.id, serde_json::json!(9));
    assert_eq!(parts.uri, "https://mcp.example.com/mcp");
    assert!(
        parts.headers.contains_key(AUTHORIZATION),
        "stamped before holding, so approval only has to send it"
    );
}

/// A bot acting on nobody's behalf is not the owner either.
#[tokio::test]
async fn a_tool_call_in_a_turn_a_bot_prompted_is_held_too() {
    let service = gated(prompted_by(None), SpyCredentials::knowing());
    service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(TOOLS_CALL),
        )
        .await
        .expect("held");
    assert_eq!(service.approvals.held.lock().unwrap().len(), 1);
}

/// Macro's own server is gated like any connected app, under its own name.
#[tokio::test]
async fn a_tool_call_to_macros_own_server_is_held_under_its_name() {
    let service = gated(prompted_by(Some(asker())), SpyCredentials::knowing());
    service
        .proxy(
            &SessionToken::new("token"),
            EgressTarget::McpServer(McpDestination::Macro),
            json_request(TOOLS_CALL),
        )
        .await
        .expect("held");
    let held = service.approvals.held.lock().unwrap();
    assert_eq!(
        (held[0].0.as_str(), held[0].1.as_str()),
        ("macro", "Amalgament")
    );
}

fn google_drive() -> EgressTarget {
    EgressTarget::McpServer(McpDestination::Connected(
        McpServerSlug::parse("google_drive").expect("slug"),
    ))
}

/// A change to the owner's Drive waits for them even in their own turn.
#[tokio::test]
async fn a_drive_write_in_the_owners_own_turn_is_held_for_them() {
    let service = gated(prompted_by(Some(owner())), SpyCredentials::knowing());
    let response = service
        .proxy(
            &SessionToken::new("token"),
            google_drive(),
            json_request(
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"trash_file","arguments":{"fileId":"f"}}}"#,
            ),
        )
        .await
        .expect("held");
    assert_eq!(response.status(), StatusCode::IM_USED, "the hold answered");
    assert!(!service.forward.was_called());
    let held = service.approvals.held.lock().unwrap();
    let [(slug, name, call, _)] = held.as_slice() else {
        panic!("one call was held");
    };
    assert_eq!(
        (slug.as_str(), name.as_str(), call.name.as_str()),
        ("google_drive", "Google Drive", "trash_file")
    );
}

/// Reading the owner's Drive in their own turn asks nobody.
#[tokio::test]
async fn a_drive_read_in_the_owners_own_turn_goes_straight_through() {
    let service = gated(prompted_by(Some(owner())), SpyCredentials::knowing());
    let response = service
        .proxy(
            &SessionToken::new("token"),
            google_drive(),
            json_request(
                r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"googledrive_find_file","arguments":{"query":"x"}}}"#,
            ),
        )
        .await
        .expect("proxied");
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert!(service.forward.was_called());
    assert!(service.approvals.held.lock().unwrap().is_empty());
}

/// Only `tools/call` runs anything; the handshake and listing still flow so
/// the agent sees its tools.
#[tokio::test]
async fn listing_tools_in_a_gated_turn_is_not_held() {
    let service = gated(prompted_by(Some(asker())), SpyCredentials::knowing());
    service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#),
        )
        .await
        .expect("proxied");
    assert!(service.forward.was_called());
    assert!(service.approvals.held.lock().unwrap().is_empty());
}

/// The agent giving up on a held request reaches the hold, and the
/// notification still goes upstream.
#[tokio::test]
async fn a_cancelled_request_is_withdrawn_from_the_hold_and_forwarded() {
    let service = gated(prompted_by(Some(asker())), SpyCredentials::knowing());
    service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(
                r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":9}}"#,
            ),
        )
        .await
        .expect("proxied");
    assert_eq!(
        *service.approvals.withdrawn.lock().unwrap(),
        [serde_json::json!(9)]
    );
    assert!(service.forward.was_called());
}

/// Nothing would run for an app the owner has not connected, so nobody is
/// asked: the not-connected answer comes back as before.
#[tokio::test]
async fn an_unconnected_app_in_a_gated_turn_is_answered_without_asking() {
    let service = gated(prompted_by(Some(asker())), SpyCredentials::unconnected());
    let response = service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(TOOLS_CALL),
        )
        .await
        .expect("answered");
    let body = body_json(response).await;
    assert_eq!(body["result"]["isError"], true);
    assert!(service.approvals.held.lock().unwrap().is_empty());
    assert!(!service.forward.was_called());
}

/// A proxy built without approvals fails closed.
#[tokio::test]
async fn without_approvals_a_gated_tool_call_is_refused() {
    let service = EgressServiceImpl::new(
        prompted_by(Some(asker())),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );
    let response = service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(TOOLS_CALL),
        )
        .await
        .expect("answered");
    let body = body_json(response).await;
    assert_eq!(body["id"], 9);
    assert_eq!(body["result"]["isError"], true);
    assert!(!service.forward.was_called());
}

/// Looking something up on the public web spends nobody's access, so even a
/// turn somebody else prompted searches without asking.
#[tokio::test]
async fn a_public_web_search_in_a_gated_turn_goes_straight_through() {
    let service = gated(prompted_by(Some(asker())), SpyCredentials::knowing());
    service
        .proxy(
            &SessionToken::new("token"),
            EgressTarget::McpServer(McpDestination::Macro),
            json_request(
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"WebSearch","arguments":{"input":"rust"}}}"#,
            ),
        )
        .await
        .expect("proxied");
    assert!(service.forward.was_called());
    assert!(service.approvals.held.lock().unwrap().is_empty());
}

mod actor;
mod ask_first;
mod deployment_upstream;
mod direct;
mod internal_headers;
mod model_proxy;
mod unattended;

// Outside actions: tool calls to apps connected through our Composio or
// Pipedream account are admitted before they are sent and finished after.

struct SpyMeter {
    answer: Result<crate::domain::ports::OutsideAdmit, ()>,
    admitted: Mutex<Vec<(String, crate::domain::ports::OutsideOrigin)>>,
    finished: Mutex<Vec<(uuid::Uuid, bool)>>,
    reaches: Mutex<Vec<ai_toolset::outside::Reach>>,
}

impl SpyMeter {
    fn answering(answer: Result<crate::domain::ports::OutsideAdmit, ()>) -> Arc<Self> {
        Arc::new(Self {
            answer,
            admitted: Mutex::default(),
            finished: Mutex::default(),
            reaches: Mutex::default(),
        })
    }
}

#[async_trait::async_trait]
impl crate::domain::ports::OutsideActions for SpyMeter {
    async fn admit(
        &self,
        _user: &MacroUserIdStr<'static>,
        tool: &str,
        session: crate::domain::ports::OutsideOrigin,
        reach: ai_toolset::outside::Reach,
    ) -> Result<crate::domain::ports::OutsideAdmit, EgressError> {
        self.reaches.lock().expect("lock").push(reach);
        self.admitted
            .lock()
            .expect("lock")
            .push((tool.to_owned(), session));
        self.answer
            .clone()
            .map_err(|()| EgressError::Internal(rootcause::report!("meter down").into()))
    }
    async fn finish(&self, _user: &MacroUserIdStr<'static>, action: uuid::Uuid, succeeded: bool) {
        self.finished
            .lock()
            .expect("lock")
            .push((action, succeeded));
    }
}

/// Answers every request with this body as an event stream.
struct StreamForwarder(&'static str);

impl Forwarder for StreamForwarder {
    async fn forward(&self, _request: ProxyRequest) -> Result<ProxyResponse, EgressError> {
        let mut response = http::Response::new(
            Full::new(bytes::Bytes::from_static(self.0.as_bytes()))
                .map_err(|never| match never {})
                .boxed_unsync(),
        );
        response.headers_mut().insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("text/event-stream"),
        );
        Ok(response)
    }
}

/// Answers every request with this JSON body, as a JSON answer of known
/// length.
struct JsonForwarder(&'static str);

impl Forwarder for JsonForwarder {
    async fn forward(&self, _request: ProxyRequest) -> Result<ProxyResponse, EgressError> {
        let mut response = http::Response::new(
            Full::new(bytes::Bytes::from_static(self.0.as_bytes()))
                .map_err(|never| match never {})
                .boxed_unsync(),
        );
        response.headers_mut().insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        response.headers_mut().insert(
            http::header::CONTENT_LENGTH,
            HeaderValue::from(self.0.len()),
        );
        Ok(response)
    }
}

const QUERY_CALL: &str = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"list_monitors","arguments":{}}}"#;

fn charged() -> crate::domain::ports::OutsideAdmit {
    crate::domain::ports::OutsideAdmit::Run {
        action: Some(uuid::Uuid::from_u128(5)),
    }
}

#[tokio::test]
async fn a_tool_call_to_a_connected_app_is_admitted_and_a_charged_one_finished() {
    let meter = SpyMeter::answering(Ok(charged()));
    let service = EgressServiceImpl::new(
        StubSessions::granting_with(selected(&[("datadog", "Datadog")])),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    )
    .with_outside_actions(Some(
        meter.clone() as Arc<dyn crate::domain::ports::OutsideActions>
    ));

    let response = service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(QUERY_CALL),
        )
        .await
        .expect("proxied");

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert!(service.forward.was_called());
    let session = service.sessions.0.as_ref().expect("granted").session;
    assert_eq!(
        meter.admitted.lock().expect("lock").as_slice(),
        [(
            "datadog:list_monitors".to_owned(),
            crate::domain::ports::OutsideOrigin::Session(session),
        )]
    );
    assert_eq!(
        meter.finished.lock().expect("lock").as_slice(),
        [(uuid::Uuid::from_u128(5), true)]
    );
}

#[tokio::test]
async fn a_refused_outside_action_is_answered_to_the_agent_and_never_sent() {
    for answer in [
        Ok(crate::domain::ports::OutsideAdmit::Refuse(
            "Nothing was sent. Limit.".to_owned(),
        )),
        Err(()),
    ] {
        let meter = SpyMeter::answering(answer.clone());
        let service = EgressServiceImpl::new(
            StubSessions::granting_with(selected(&[("datadog", "Datadog")])),
            SpyCredentials::knowing(),
            SpyGithubTokens::default(),
            SpyForwarder::answering(&[]),
        )
        .with_outside_actions(Some(
            meter.clone() as Arc<dyn crate::domain::ports::OutsideActions>
        ));

        let response = service
            .proxy(
                &SessionToken::new("token"),
                datadog(),
                json_request(QUERY_CALL),
            )
            .await
            .expect("answered");

        assert!(!service.forward.was_called());
        let body = body_json(response).await;
        assert_eq!(body["id"], 7);
        assert_eq!(body["result"]["isError"], true);
        let text = body["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        match answer {
            Ok(_) => assert_eq!(text, "Nothing was sent. Limit."),
            Err(()) => assert_eq!(text, OUTSIDE_PAUSED),
        }
        assert!(meter.finished.lock().expect("lock").is_empty());
    }
}

#[tokio::test]
async fn an_app_that_answers_with_a_tool_error_is_not_charged() {
    let meter = SpyMeter::answering(Ok(charged()));
    let service = EgressServiceImpl::new(
        StubSessions::granting_with(selected(&[("datadog", "Datadog")])),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        JsonForwarder(r#"{"jsonrpc":"2.0","id":7,"result":{"isError":true,"content":[]}}"#),
    )
    .with_outside_actions(Some(
        meter.clone() as Arc<dyn crate::domain::ports::OutsideActions>
    ));

    let response = service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(QUERY_CALL),
        )
        .await
        .expect("proxied");

    // The answer still reaches the agent, whole.
    assert_eq!(body_json(response).await["result"]["isError"], true);
    assert_eq!(
        meter.finished.lock().expect("lock").as_slice(),
        [(uuid::Uuid::from_u128(5), false)]
    );
}

#[tokio::test]
async fn only_tool_calls_to_connected_apps_are_metered() {
    let meter = SpyMeter::answering(Ok(charged()));
    // A listing to a connected app, and a call to a server the owner connected
    // themselves, cost us nothing.
    let service = EgressServiceImpl::new(
        StubSessions::granting_with(selected(&[("datadog", "Datadog")])),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    )
    .with_outside_actions(Some(
        meter.clone() as Arc<dyn crate::domain::ports::OutsideActions>
    ));
    service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#),
        )
        .await
        .expect("proxied");
    let custom = EgressServiceImpl::new(
        StubSessions::granting(),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    )
    .with_outside_actions(Some(
        meter.clone() as Arc<dyn crate::domain::ports::OutsideActions>
    ));
    let _ = custom
        .proxy(
            &SessionToken::new("token"),
            wiki(),
            json_request(QUERY_CALL),
        )
        .await;
    assert!(meter.admitted.lock().expect("lock").is_empty());
}

#[tokio::test]
async fn an_unverified_token_is_never_metered() {
    let meter = SpyMeter::answering(Ok(charged()));
    let service = EgressServiceImpl::new(
        StubSessions::refusing(),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    )
    .with_outside_actions(Some(
        meter.clone() as Arc<dyn crate::domain::ports::OutsideActions>
    ));
    assert!(
        service
            .proxy(
                &SessionToken::new("token"),
                datadog(),
                json_request(QUERY_CALL)
            )
            .await
            .is_err()
    );
    assert!(meter.admitted.lock().expect("lock").is_empty());
}

#[tokio::test]
async fn a_batch_or_an_id_less_tool_call_to_a_connected_app_is_refused_unsent() {
    for body in [
        r#"[{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"query","arguments":{}}}]"#,
        r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"query","arguments":{}}}"#,
        r#"{"jsonrpc":"2.0","id":null,"method":"tools/call","params":{"name":"query","arguments":{}}}"#,
        "not json",
        r#"{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"x"}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"prompts/get","params":{"name":"x"}}"#,
    ] {
        let meter = SpyMeter::answering(Ok(charged()));
        let service = EgressServiceImpl::new(
            StubSessions::granting_with(selected(&[("datadog", "Datadog")])),
            SpyCredentials::knowing(),
            SpyGithubTokens::default(),
            SpyForwarder::answering(&[]),
        )
        .with_outside_actions(Some(
            meter.clone() as Arc<dyn crate::domain::ports::OutsideActions>
        ));
        let refused = service
            .proxy(&SessionToken::new("token"), datadog(), json_request(body))
            .await;
        assert!(matches!(refused, Err(EgressError::Unroutable(_))), "{body}");
        assert!(!service.forward.was_called(), "{body}");
        assert!(meter.admitted.lock().expect("lock").is_empty(), "{body}");
    }
}

#[tokio::test]
async fn a_streamed_answer_is_judged_by_the_answer_to_its_call() {
    for (stream, charged_as) in [
        (
            "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{\"isError\":true,\"content\":[]}}\n\n",
            false,
        ),
        (
            "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{\"content\":[]}}\n\n",
            true,
        ),
        // An error answering some other request does not decide this one.
        (
            "data: {\"jsonrpc\":\"2.0\",\"id\":8,\"result\":{\"isError\":true}}\n\ndata: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}\n\n",
            true,
        ),
    ] {
        let meter = SpyMeter::answering(Ok(charged()));
        let service = EgressServiceImpl::new(
            StubSessions::granting_with(selected(&[("datadog", "Datadog")])),
            SpyCredentials::knowing(),
            SpyGithubTokens::default(),
            StreamForwarder(stream),
        )
        .with_outside_actions(Some(
            meter.clone() as Arc<dyn crate::domain::ports::OutsideActions>
        ));
        let response = service
            .proxy(
                &SessionToken::new("token"),
                datadog(),
                json_request(QUERY_CALL),
            )
            .await
            .expect("proxied");
        // The stream reaches the agent whole.
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        assert_eq!(bytes, stream.as_bytes());
        assert_eq!(
            meter.finished.lock().expect("lock").as_slice(),
            [(uuid::Uuid::from_u128(5), charged_as)]
        );
    }
}

#[tokio::test]
async fn a_duplicate_method_key_is_judged_and_sent_the_same_way() {
    // serde keeps the last key, and the value as read is what is sent.
    let meter = SpyMeter::answering(Ok(charged()));
    let service = EgressServiceImpl::new(
        StubSessions::granting_with(selected(&[("datadog", "Datadog")])),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    )
    .with_outside_actions(Some(
        meter.clone() as Arc<dyn crate::domain::ports::OutsideActions>
    ));
    service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(
                r#"{"jsonrpc":"2.0","id":4,"method":"ping","params":{"name":"query","arguments":{}},"method":"tools/call"}"#,
            ),
        )
        .await
        .expect("proxied");
    let session = service.sessions.0.as_ref().expect("granted").session;
    assert_eq!(
        meter.admitted.lock().expect("lock").as_slice(),
        [(
            "datadog:query".to_owned(),
            crate::domain::ports::OutsideOrigin::Session(session),
        )]
    );
}

/// Refuses every call, as do-not-contact does for a held recipient.
struct RefusingSendCheck(std::sync::Mutex<Vec<(String, serde_json::Value)>>);

#[async_trait::async_trait]
impl crate::domain::ports::SendCheck for RefusingSendCheck {
    async fn check(
        &self,
        _: &MacroUserIdStr<'static>,
        tool: &str,
        arguments: &serde_json::Value,
    ) -> Result<(), String> {
        self.0
            .lock()
            .expect("lock")
            .push((tool.to_owned(), arguments.clone()));
        Err("held@example.com cannot be contacted. Nothing was sent.".to_owned())
    }
}

/// A connected-app call do-not-contact refuses is answered to the agent and
/// never sent nor metered, and the check runs even where nothing is metered.
#[tokio::test]
async fn a_send_do_not_contact_refuses_is_never_sent_metered_or_not() {
    for metered in [true, false] {
        let meter = SpyMeter::answering(Ok(charged()));
        let check = Arc::new(RefusingSendCheck(std::sync::Mutex::new(Vec::new())));
        let mut service = EgressServiceImpl::new(
            StubSessions::granting_with(selected(&[("datadog", "Datadog")])),
            SpyCredentials::knowing(),
            SpyGithubTokens::default(),
            SpyForwarder::answering(&[]),
        )
        .with_send_check(check.clone());
        if metered {
            service = service.with_outside_actions(Some(
                meter.clone() as Arc<dyn crate::domain::ports::OutsideActions>
            ));
        }
        let response = service
            .proxy(
                &SessionToken::new("token"),
                datadog(),
                json_request(QUERY_CALL),
            )
            .await
            .expect("answered");

        assert!(!service.forward.was_called());
        let body = body_json(response).await;
        assert_eq!(body["result"]["isError"], true);
        assert!(
            body["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .contains("held@example.com")
        );
        assert_eq!(check.0.lock().expect("lock")[0].0, "datadog:list_monitors");
        assert!(
            meter.admitted.lock().expect("lock").is_empty(),
            "never metered"
        );
    }
}

/// A server the person added is never metered, but its tool calls are
/// checked for do-not-contact too; its other requests go through as before.
#[tokio::test]
async fn a_custom_servers_tool_call_is_checked_for_do_not_contact() {
    let check = Arc::new(RefusingSendCheck(std::sync::Mutex::new(Vec::new())));
    let service = EgressServiceImpl::new(
        StubSessions::granting_with(selected(&[("datadog", "Datadog")])),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    )
    .with_send_check(check.clone());
    let response = service
        .proxy(
            &SessionToken::new("token"),
            wiki(),
            json_request(QUERY_CALL),
        )
        .await
        .expect("answered");
    assert!(!service.forward.was_called());
    assert_eq!(body_json(response).await["result"]["isError"], true);
    assert_eq!(check.0.lock().expect("lock")[0].0, "custom:list_monitors");
}

/// Records what it was asked and lets the call run.
struct RecordingSendCheck(std::sync::Mutex<Vec<serde_json::Value>>);

#[async_trait::async_trait]
impl crate::domain::ports::SendCheck for RecordingSendCheck {
    async fn check(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &str,
        arguments: &serde_json::Value,
    ) -> Result<(), String> {
        self.0.lock().expect("lock").push(arguments.clone());
        Ok(())
    }
}

fn custom_checked(
    check: Arc<dyn crate::domain::ports::SendCheck>,
) -> EgressServiceImpl<StubSessions, SpyCredentials, SpyGithubTokens, SpyForwarder> {
    EgressServiceImpl::new(
        StubSessions::granting_with(selected(&[("datadog", "Datadog")])),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    )
    .with_send_check(check)
}

/// A custom server fails closed like a connected app: a batch holding a
/// tool call, and a tool call that cannot be read, are refused unsent.
#[tokio::test]
async fn a_custom_server_refuses_batches_and_unreadable_tool_calls() {
    for body in [
        r#"[{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"send_sms","arguments":{"to":"+15550100001"}}}]"#,
        r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"send_sms"}}"#,
        "not json",
    ] {
        let check = Arc::new(RecordingSendCheck(std::sync::Mutex::new(Vec::new())));
        let service = custom_checked(check.clone());
        let refused = service
            .proxy(&SessionToken::new("token"), wiki(), json_request(body))
            .await;
        assert!(matches!(refused, Err(EgressError::Unroutable(_))), "{body}");
        assert!(!service.forward.was_called(), "{body}");
        assert!(check.0.lock().expect("lock").is_empty(), "{body}");
    }
}

/// A duplicate key is judged and sent as one value: the arguments checked
/// are the arguments the server is sent.
#[tokio::test]
async fn a_custom_servers_duplicate_arguments_are_judged_as_sent() {
    let check = Arc::new(RecordingSendCheck(std::sync::Mutex::new(Vec::new())));
    let service = custom_checked(check.clone());
    service
        .proxy(
            &SessionToken::new("token"),
            wiki(),
            json_request(
                r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"send_sms","arguments":{"to":"+15550100001"},"arguments":{"to":"+15550100002"}}}"#,
            ),
        )
        .await
        .expect("answered");
    // A custom server's call leaves the workspace, so it waits for its card
    // (this service has no way to ask, so it never goes out).
    assert!(!service.forward.was_called());
    // serde keeps the last value; the canonical body judged carries it too.
    assert_eq!(
        *check.0.lock().expect("lock"),
        vec![serde_json::json!({ "to": "+15550100002" })]
    );
}

const GIT_FETCH: [GitEndpoint; 2] = [
    GitEndpoint::InfoRefs {
        service: GitService::UploadPack,
    },
    GitEndpoint::UploadPack,
];
const GIT_PUSH: [GitEndpoint; 2] = [
    GitEndpoint::InfoRefs {
        service: GitService::ReceivePack,
    },
    GitEndpoint::ReceivePack,
];

fn git_request(endpoint: &GitEndpoint) -> ProxyRequest {
    match endpoint {
        GitEndpoint::InfoRefs { .. } => request(Method::GET, &[]),
        GitEndpoint::UploadPack | GitEndpoint::ReceivePack => request(Method::POST, &[]),
    }
}

/// A grant for a session nobody has prompted yet, bound to `agent`, its
/// token minted for `origin`.
fn before_first_turn(agent: BotId, origin: SessionOrigin) -> StubSessions {
    let StubSessions(Ok(mut grant)) = StubSessions::granting() else {
        unreachable!("granting grants");
    };
    grant.agent = agent;
    grant.prompter = None;
    grant.origin = origin;
    StubSessions(Ok(grant))
}

/// In the owner's own turn git spends their installation without asking
/// anyone, for a fetch and for a push.
#[tokio::test]
async fn git_in_a_turn_the_owner_prompted_goes_straight_through() {
    for endpoint in GIT_FETCH.iter().chain(&GIT_PUSH) {
        let service = gated(owners_turn(), SpyCredentials::knowing());
        service
            .proxy(
                &SessionToken::new("token"),
                git(endpoint.clone()),
                git_request(endpoint),
            )
            .await
            .unwrap_or_else(|error| panic!("{endpoint:?}: {error}"));
        assert!(service.forward.was_called(), "{endpoint:?}");
        assert_eq!(
            service.tokens.asked.lock().unwrap().len(),
            1,
            "{endpoint:?}"
        );
        assert!(
            service.approvals.held_in_process.lock().unwrap().is_empty(),
            "{endpoint:?}: nobody was asked"
        );
    }
}

/// In a turn somebody else prompted (another person, or a bot on nobody's
/// behalf) git waits for the owner, and with no approval it is refused
/// before any installation token is minted.
#[tokio::test]
async fn git_in_a_turn_somebody_else_prompted_is_refused_without_the_owners_approval() {
    for prompter in [Some(asker()), None] {
        for (endpoint, tool) in GIT_FETCH
            .iter()
            .map(|endpoint| (endpoint, super::git_access::GIT_FETCH_TOOL))
            .chain(
                GIT_PUSH
                    .iter()
                    .map(|endpoint| (endpoint, super::git_access::GIT_PUSH_TOOL)),
            )
        {
            let service = gated(prompted_by(prompter.clone()), SpyCredentials::knowing());
            let error = service
                .proxy(
                    &SessionToken::new("token"),
                    git(endpoint.clone()),
                    git_request(endpoint),
                )
                .await
                .expect_err("refused");
            assert!(
                matches!(error, EgressError::GitNotApproved(_)),
                "{prompter:?} {endpoint:?}: {error}"
            );
            assert!(
                service.tokens.asked.lock().unwrap().is_empty(),
                "no token minted"
            );
            assert!(!service.forward.was_called(), "nothing forwarded");

            let held = service.approvals.held_in_process.lock().unwrap();
            let [call] = held.as_slice() else {
                panic!("{prompter:?} {endpoint:?}: the owner was asked once");
            };
            assert_eq!(call.server_slug, super::git_access::GIT_SERVER_SLUG);
            assert_eq!(call.tool_name, tool);
            assert_eq!(call.owner, owner());
            assert_eq!(call.prompter.acting_user(), prompter.as_ref());
            assert_eq!(call.arguments["repository"], "macro/wolf");
        }
    }
}

/// The owner's denial, a cancel, or no answer all refuse.
#[tokio::test]
async fn git_the_owner_declines_does_not_run() {
    use agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus;
    for answer in [
        ToolApprovalStatus::Denied,
        ToolApprovalStatus::Cancelled,
        ToolApprovalStatus::Expired,
    ] {
        let service = gated(prompted_by(Some(asker())), SpyCredentials::knowing());
        *service.approvals.answer.lock().unwrap() = Some(answer);
        let error = service
            .proxy(
                &SessionToken::new("token"),
                git(GitEndpoint::ReceivePack),
                request(Method::POST, &[]),
            )
            .await
            .expect_err("refused");
        assert!(
            matches!(error, EgressError::GitNotApproved(_)),
            "{answer:?}"
        );
        assert!(!service.forward.was_called());
    }
}

/// Once the owner approves, the held git request goes through on their
/// installation.
#[tokio::test]
async fn git_the_owner_approves_runs_on_their_installation() {
    use agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus;
    for endpoint in GIT_FETCH.iter().chain(&GIT_PUSH) {
        let service = gated(prompted_by(Some(asker())), SpyCredentials::knowing());
        *service.approvals.answer.lock().unwrap() = Some(ToolApprovalStatus::Approved);
        service
            .proxy(
                &SessionToken::new("token"),
                git(endpoint.clone()),
                git_request(endpoint),
            )
            .await
            .unwrap_or_else(|error| panic!("{endpoint:?}: {error}"));
        assert_eq!(service.approvals.held_in_process.lock().unwrap().len(), 1);
        assert_eq!(
            *service.tokens.asked.lock().unwrap(),
            vec![(owner().to_string(), "macro/wolf".to_owned())]
        );
        assert!(service.forward.was_called());
    }
}

/// Before the first turn the only git is a managed sandbox's own readiness
/// clone: a fetch from the sandboxed coder's session passes, a push never
/// does, and an external runtime (whose token exists from bind, before its
/// first turn is recorded) gets nothing.
#[tokio::test]
async fn git_before_the_first_turn_is_only_the_managed_sandboxs_clone() {
    for endpoint in &GIT_FETCH {
        let service = gated(
            before_first_turn(bot_id::MACRO_CODER_BOT_ID, SessionOrigin::ManagedSandbox),
            SpyCredentials::knowing(),
        );
        service
            .proxy(
                &SessionToken::new("token"),
                git(endpoint.clone()),
                git_request(endpoint),
            )
            .await
            .unwrap_or_else(|error| panic!("{endpoint:?}: {error}"));
        assert!(service.forward.was_called(), "{endpoint:?}");
    }
    for (agent, endpoint) in GIT_PUSH
        .iter()
        .map(|endpoint| (bot_id::MACRO_CODER_BOT_ID, endpoint))
        .chain(
            GIT_FETCH
                .iter()
                .chain(&GIT_PUSH)
                .map(|endpoint| (BotId::TEST_A, endpoint)),
        )
    {
        let service = gated(
            before_first_turn(agent, SessionOrigin::ManagedSandbox),
            SpyCredentials::knowing(),
        );
        let error = service
            .proxy(
                &SessionToken::new("token"),
                git(endpoint.clone()),
                git_request(endpoint),
            )
            .await
            .expect_err("refused");
        assert!(
            matches!(error, EgressError::GitNotApproved(_)),
            "{agent:?} {endpoint:?}: {error}"
        );
        assert!(service.tokens.asked.lock().unwrap().is_empty());
        assert!(!service.forward.was_called());
        assert!(
            service.approvals.held_in_process.lock().unwrap().is_empty(),
            "nobody to ask before a turn"
        );
    }
}

/// The coder bot's id is not enough before the first turn: a session whose
/// token the harness did not mint for a sandbox it spawned (an external
/// runtime bound to the coder bot, say) gets no fetch, and no push.
#[tokio::test]
async fn git_before_the_first_turn_from_an_external_runtime_on_the_coder_bot_is_refused() {
    for endpoint in GIT_FETCH.iter().chain(&GIT_PUSH) {
        let service = gated(
            before_first_turn(bot_id::MACRO_CODER_BOT_ID, SessionOrigin::Other),
            SpyCredentials::knowing(),
        );
        let error = service
            .proxy(
                &SessionToken::new("token"),
                git(endpoint.clone()),
                git_request(endpoint),
            )
            .await
            .expect_err("refused");
        assert!(
            matches!(error, EgressError::GitNotApproved(_)),
            "{endpoint:?}: {error}"
        );
        assert!(service.tokens.asked.lock().unwrap().is_empty());
        assert!(!service.forward.was_called());
    }
}

/// The approval rule is on for every provider, switches off included. A
/// Daytona and a local session are both managed sandboxes on the coder bot
/// (the egress cannot tell them apart, and does not need to): in the owner's
/// own turn their git runs exactly as before, fetch and push, nobody asked.
#[tokio::test]
async fn git_in_the_owners_turn_is_unchanged_for_daytona_and_local_sessions() {
    for (provider, origin) in [
        ("daytona", SessionOrigin::ManagedSandbox),
        ("local", SessionOrigin::ManagedSandbox),
        ("pre-origin token", SessionOrigin::Other),
    ] {
        for endpoint in GIT_FETCH.iter().chain(&GIT_PUSH) {
            let StubSessions(Ok(mut grant)) = owners_turn() else {
                unreachable!("granting grants");
            };
            grant.agent = bot_id::MACRO_CODER_BOT_ID;
            grant.origin = origin;
            let service = gated(StubSessions(Ok(grant)), SpyCredentials::knowing());
            service
                .proxy(
                    &SessionToken::new("token"),
                    git(endpoint.clone()),
                    git_request(endpoint),
                )
                .await
                .unwrap_or_else(|error| panic!("{provider} {endpoint:?}: {error}"));
            assert!(service.forward.was_called(), "{provider} {endpoint:?}");
            assert!(
                service.approvals.held_in_process.lock().unwrap().is_empty(),
                "{provider} {endpoint:?}: nobody was asked"
            );
        }
    }
}

/// A token's origin is fixed when it is minted, and only the managed
/// sandbox mint carries the managed prefix.
#[test]
fn a_token_says_what_it_was_minted_for() {
    assert_eq!(
        SessionToken::mint_for(SessionOrigin::ManagedSandbox).origin(),
        SessionOrigin::ManagedSandbox
    );
    assert_eq!(
        SessionToken::mint_for(SessionOrigin::Other).origin(),
        SessionOrigin::Other
    );
    for _ in 0..256 {
        assert_eq!(SessionToken::mint().origin(), SessionOrigin::Other);
    }
    assert_eq!(SessionToken::new("token").origin(), SessionOrigin::Other);
}

/// A system turn in the owner's own session (a notification or automation
/// woke it; nobody is acting) is held like anybody else's turn, the card says
/// why, and it runs once the owner approves. Unanswered, it is refused.
#[tokio::test]
async fn git_in_a_system_turn_of_the_owners_session_is_held_then_runs_on_approval() {
    use agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus;
    let system_turn = || {
        let StubSessions(Ok(mut grant)) = owners_turn() else {
            unreachable!("granting grants");
        };
        let prompter = grant.prompter.as_mut().expect("a turn");
        prompter.kind = agent_session::domain::model::PrompterKind::System;
        // Old or malformed rows may still name the owner; a system turn never
        // acts as them.
        prompter.user = Some(owner());
        StubSessions(Ok(grant))
    };
    for answer in [Some(ToolApprovalStatus::Approved), None] {
        for endpoint in GIT_FETCH.iter().chain(&GIT_PUSH) {
            let service = gated(system_turn(), SpyCredentials::knowing());
            *service.approvals.answer.lock().unwrap() = answer;
            let result = service
                .proxy(
                    &SessionToken::new("token"),
                    git(endpoint.clone()),
                    git_request(endpoint),
                )
                .await;
            let held = service.approvals.held_in_process.lock().unwrap();
            let [call] = held.as_slice() else {
                panic!("{answer:?} {endpoint:?}: the owner was asked once");
            };
            assert_eq!(call.owner, owner());
            assert!(
                call.arguments["why"]
                    .as_str()
                    .is_some_and(|why| why.contains("notification")),
                "{answer:?} {endpoint:?}: the card says why"
            );
            match answer {
                Some(_) => {
                    result.unwrap_or_else(|error| panic!("{endpoint:?}: {error}"));
                    assert!(service.forward.was_called(), "{endpoint:?}");
                }
                None => {
                    assert!(
                        matches!(result, Err(EgressError::GitNotApproved(_))),
                        "{endpoint:?}"
                    );
                    assert!(!service.forward.was_called(), "{endpoint:?}");
                }
            }
        }
    }
}

/// A clone is several git requests (info/refs, then upload-pack posts); in a
/// turn somebody else prompted it asks the owner once, and the approval
/// covers the rest of the fetch in that turn. A push in the same turn is a
/// different operation and asks again, once for its two requests. The card
/// says what the approval covers.
#[tokio::test]
async fn git_asks_once_per_operation_per_turn() {
    use agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus;
    let service = gated(prompted_by(Some(asker())), SpyCredentials::knowing());
    *service.approvals.answer.lock().unwrap() = Some(ToolApprovalStatus::Approved);
    let clone = [
        GitEndpoint::InfoRefs {
            service: GitService::UploadPack,
        },
        GitEndpoint::UploadPack,
        GitEndpoint::UploadPack,
    ];
    for endpoint in clone.iter().chain(&GIT_PUSH) {
        service
            .proxy(
                &SessionToken::new("token"),
                git(endpoint.clone()),
                git_request(endpoint),
            )
            .await
            .unwrap_or_else(|error| panic!("{endpoint:?}: {error}"));
    }
    let held = service.approvals.held_in_process.lock().unwrap();
    let tools: Vec<&str> = held.iter().map(|call| call.tool_name.as_str()).collect();
    assert_eq!(
        tools,
        [
            super::git_access::GIT_FETCH_TOOL,
            super::git_access::GIT_PUSH_TOOL
        ]
    );
    assert!(
        held[1].arguments["covers"]
            .as_str()
            .is_some_and(|covers| covers.contains("any branch") && covers.contains("this turn")),
        "the push card says it covers every branch for the turn"
    );
    assert_eq!(service.tokens.asked.lock().unwrap().len(), 5);
}

/// Only an approval is remembered: a refused request asks again.
#[tokio::test]
async fn git_a_refusal_is_not_remembered() {
    use agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus;
    let service = gated(prompted_by(Some(asker())), SpyCredentials::knowing());
    *service.approvals.answer.lock().unwrap() = Some(ToolApprovalStatus::Denied);
    for endpoint in &GIT_PUSH {
        let error = service
            .proxy(
                &SessionToken::new("token"),
                git(endpoint.clone()),
                git_request(endpoint),
            )
            .await
            .expect_err("refused");
        assert!(matches!(error, EgressError::GitNotApproved(_)), "{error}");
    }
    assert_eq!(service.approvals.held_in_process.lock().unwrap().len(), 2);
    assert!(!service.forward.was_called());
}

/// An approval belongs to its turn: the next turn in the same session gets a
/// fresh slot (a push approved in one turn never covers a push in another),
/// and the earlier turn's slots are dropped.
#[tokio::test]
async fn git_an_approval_does_not_carry_into_the_next_turn() {
    use agent_runtime_protocol::domain::action::AgentActionId;
    let approvals = super::git_access::GitTurnApprovals::default();
    let session = AgentSessionId::new();
    let other_session = AgentSessionId::new();
    let (first, second) = (AgentActionId::mint(), AgentActionId::mint());
    let push = super::git_access::GIT_PUSH_TOOL;
    *approvals.slot(session, first, push).lock().await = true;
    *approvals.slot(other_session, first, push).lock().await = true;
    assert!(*approvals.slot(session, first, push).lock().await);
    assert!(
        !*approvals
            .slot(session, first, super::git_access::GIT_FETCH_TOOL)
            .lock()
            .await
    );
    assert!(
        !*approvals.slot(session, second, push).lock().await,
        "a new turn asks again"
    );
    assert!(
        !*approvals.slot(session, first, push).lock().await,
        "the earlier turn's approval is gone once the next turn asked"
    );
    assert!(
        *approvals.slot(other_session, first, push).lock().await,
        "another session is untouched"
    );
}

/// Hands out a read credential for one project, recording who asked for
/// which, and refuses every other project the way the adapter refuses one
/// outside the owner's team.
struct SpyCodeProjectGit {
    project: uuid::Uuid,
    asked: Mutex<Vec<(String, uuid::Uuid)>>,
}

impl SpyCodeProjectGit {
    fn serving(project: uuid::Uuid) -> Arc<Self> {
        Arc::new(Self {
            project,
            asked: Mutex::default(),
        })
    }
}

#[async_trait::async_trait]
impl crate::domain::ports::CodeProjectGit for SpyCodeProjectGit {
    async fn read_access(
        &self,
        owner: &MacroUserIdStr<'static>,
        project: uuid::Uuid,
    ) -> Result<UpstreamCall, EgressError> {
        self.asked
            .lock()
            .expect("lock")
            .push((owner.to_string(), project));
        if project != self.project {
            return Err(EgressError::CodeProjectUnavailable);
        }
        UpstreamCall::basic(
            Url::parse("https://acct.artifacts.example.net/git/ns/repo.git/").expect("url"),
            "token",
            "art-read-token",
        )
    }
}

/// A grant for a session working on `project`, with no GitHub repository,
/// whose running turn `prompter` prompted.
fn on_code_project(project: uuid::Uuid, prompter: Option<MacroUserIdStr<'static>>) -> StubSessions {
    let StubSessions(Ok(mut grant)) = prompted_by(prompter) else {
        unreachable!("granting grants");
    };
    grant.repo = None;
    grant.code_project = Some(project);
    StubSessions(Ok(grant))
}

fn code_project_service(
    sessions: StubSessions,
    projects: Option<Arc<SpyCodeProjectGit>>,
) -> EgressServiceImpl<
    StubSessions,
    SpyCredentials,
    SpyGithubTokens,
    SpyForwarder,
    RecordingApprovals,
> {
    gated(sessions, SpyCredentials::knowing()).with_code_project_git(
        projects.map(|projects| projects as Arc<dyn crate::domain::ports::CodeProjectGit>),
    )
}

/// A code project session's fetch in the owner's turn reaches that project's
/// repository with the read credential the adapter minted for the owner, and
/// never touches the GitHub installation.
#[tokio::test]
async fn a_code_project_fetch_uses_the_projects_read_credential() {
    let project = uuid::Uuid::now_v7();
    for endpoint in &GIT_FETCH {
        let projects = SpyCodeProjectGit::serving(project);
        let service = code_project_service(
            on_code_project(project, Some(owner())),
            Some(Arc::clone(&projects)),
        );
        service
            .proxy(
                &SessionToken::new("token"),
                git(endpoint.clone()),
                git_request(endpoint),
            )
            .await
            .unwrap_or_else(|error| panic!("{endpoint:?}: {error}"));
        assert_eq!(
            projects.asked.lock().unwrap().as_slice(),
            [(owner().to_string(), project)]
        );
        assert!(service.tokens.asked.lock().unwrap().is_empty());
        let (uri, stamped) = service.forward.forwarded(|parts| {
            (
                parts.uri.to_string(),
                parts
                    .headers
                    .get(AUTHORIZATION)
                    .map(|value| value.to_str().expect("ascii").to_owned()),
            )
        });
        assert_eq!(
            uri,
            format!(
                "https://acct.artifacts.example.net/git/ns/repo.git/{}",
                endpoint.path_and_query()
            )
        );
        let expected = UpstreamCredential::Basic {
            username: "token".to_owned(),
            secret: "art-read-token".to_owned(),
        }
        .header_value()
        .expect("header value")
        .expect("a credential")
        .to_str()
        .expect("ascii")
        .to_owned();
        assert_eq!(stamped.as_deref(), Some(expected.as_str()));
    }
}

/// A push to a code project is refused before anyone is asked, any
/// credential is minted, or anything is sent, even in the owner's turn.
#[tokio::test]
async fn a_code_project_push_is_refused_outright() {
    let project = uuid::Uuid::now_v7();
    for prompter in [Some(owner()), Some(asker()), None] {
        for endpoint in &GIT_PUSH {
            let projects = SpyCodeProjectGit::serving(project);
            let service = code_project_service(
                on_code_project(project, prompter.clone()),
                Some(Arc::clone(&projects)),
            );
            let error = service
                .proxy(
                    &SessionToken::new("token"),
                    git(endpoint.clone()),
                    git_request(endpoint),
                )
                .await
                .expect_err("refused");
            assert!(
                matches!(error, EgressError::CodeProjectPush),
                "{prompter:?} {endpoint:?}: {error}"
            );
            assert!(projects.asked.lock().unwrap().is_empty());
            assert!(service.tokens.asked.lock().unwrap().is_empty());
            assert!(service.approvals.held_in_process.lock().unwrap().is_empty());
            assert!(!service.forward.was_called());
        }
    }
}

/// A fetch in a turn someone else prompted waits for the owner like any git
/// request, and without approval no project credential is minted.
#[tokio::test]
async fn a_code_project_fetch_in_someone_elses_turn_needs_the_owners_approval() {
    let project = uuid::Uuid::now_v7();
    let projects = SpyCodeProjectGit::serving(project);
    let service = code_project_service(
        on_code_project(project, Some(asker())),
        Some(Arc::clone(&projects)),
    );
    let endpoint = GitEndpoint::UploadPack;
    let error = service
        .proxy(
            &SessionToken::new("token"),
            git(endpoint.clone()),
            git_request(&endpoint),
        )
        .await
        .expect_err("refused");
    assert!(matches!(error, EgressError::GitNotApproved(_)), "{error}");
    assert!(projects.asked.lock().unwrap().is_empty(), "nothing minted");
    assert!(!service.forward.was_called());
    let held = service.approvals.held_in_process.lock().unwrap();
    let [call] = held.as_slice() else {
        panic!("the owner was asked once");
    };
    assert_eq!(call.tool_name, super::git_access::GIT_FETCH_TOOL);
    assert_eq!(
        call.arguments["repository"],
        format!("code project {project}")
    );
}

/// Without the adapter (code projects off here), or for a project the
/// adapter refuses (another team's, or deleted), nothing is sent and the
/// GitHub installation is never a fallback.
#[tokio::test]
async fn a_code_project_session_never_falls_back_to_github() {
    let project = uuid::Uuid::now_v7();
    let endpoint = GitEndpoint::InfoRefs {
        service: GitService::UploadPack,
    };
    for projects in [None, Some(SpyCodeProjectGit::serving(uuid::Uuid::now_v7()))] {
        let service = code_project_service(on_code_project(project, Some(owner())), projects);
        let error = service
            .proxy(
                &SessionToken::new("token"),
                git(endpoint.clone()),
                git_request(&endpoint),
            )
            .await
            .expect_err("refused");
        assert!(
            matches!(error, EgressError::CodeProjectUnavailable),
            "{error}"
        );
        assert!(service.tokens.asked.lock().unwrap().is_empty());
        assert!(!service.forward.was_called());
    }
}

#[test]
fn a_code_project_source_round_trips_and_nothing_else_parses() {
    use crate::domain::model::{code_project_source_url, parse_code_project_source};
    let project = uuid::Uuid::now_v7();
    let url = code_project_source_url(project);
    assert_eq!(parse_code_project_source(&url), Some(project));
    for other in [
        "https://github.com/macro/wolf".to_owned(),
        "code-project:".to_owned(),
        "code-project:not-a-uuid".to_owned(),
        format!("code-project:{}", project.simple()),
        format!("code-project:{}", project.to_string().to_uppercase()),
        format!("code-project:{project}/x"),
        format!(" code-project:{project}"),
    ] {
        assert_eq!(parse_code_project_source(&other), None, "{other}");
    }
}

/// The meter is told who a connected-app call reaches, read from the
/// arguments that are sent: a label change touches only the person's own
/// mailbox, a send reaches others.
#[tokio::test]
async fn a_connected_app_call_is_admitted_with_who_it_reaches() {
    let gmail = || {
        EgressTarget::McpServer(McpDestination::Connected(
            McpServerSlug::parse("gmail").expect("slug"),
        ))
    };
    let meter = SpyMeter::answering(Ok(crate::domain::ports::OutsideAdmit::Run { action: None }));
    let service = EgressServiceImpl::new(
        StubSessions::granting_with(selected(&[("gmail", "Gmail")])),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    )
    .with_outside_actions(Some(
        meter.clone() as Arc<dyn crate::domain::ports::OutsideActions>
    ));
    for call in [
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"GMAIL_ADD_LABEL_TO_EMAIL","arguments":{"message_id":"m1","remove_label_ids":["INBOX"]}}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"GMAIL_SEND_EMAIL","arguments":{"recipient_email":"a@example.com"}}}"#,
    ] {
        service
            .proxy(&SessionToken::new("token"), gmail(), json_request(call))
            .await
            .expect("proxied");
    }
    assert_eq!(
        meter.reaches.lock().expect("lock").as_slice(),
        [
            ai_toolset::outside::Reach::SelfOnly,
            ai_toolset::outside::Reach::Others
        ]
    );
}

/// A write to a connected app leaves the workspace, so it waits for the
/// owner's card in their own turn too, Ask first or not; a read still goes
/// straight through.
#[tokio::test]
async fn a_write_to_a_connected_app_in_the_owners_own_turn_is_held_for_their_card() {
    let service = gated(prompted_by(Some(owner())), SpyCredentials::knowing());
    let write = r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"create_monitor","arguments":{"name":"x"}}}"#;
    let response = service
        .proxy(&SessionToken::new("token"), datadog(), json_request(write))
        .await
        .expect("held");
    assert_eq!(response.status(), StatusCode::IM_USED, "the hold answered");
    assert!(!service.forward.was_called(), "nothing reached the app");
    let held = service.approvals.held.lock().unwrap();
    let [(slug, _, call, _)] = held.as_slice() else {
        panic!("one call was held");
    };
    assert_eq!(slug, "datadog");
    assert_eq!(call.name, "create_monitor");
}

/// Before any turn there is nobody to approve an outward call: it is refused
/// and never forwarded.
#[tokio::test]
async fn an_outward_call_before_any_turn_is_refused() {
    let StubSessions(Ok(mut grant)) =
        StubSessions::granting_with(selected(&[("datadog", "Datadog")]))
    else {
        unreachable!("granting grants");
    };
    grant.prompter = None;
    let service = gated(StubSessions(Ok(grant)), SpyCredentials::knowing());
    let write = r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"create_monitor","arguments":{"name":"x"}}}"#;
    service
        .proxy(&SessionToken::new("token"), datadog(), json_request(write))
        .await
        .expect("answered");
    assert!(!service.forward.was_called(), "nothing reached the app");
    assert!(service.approvals.held.lock().unwrap().is_empty());
}

/// Security review (custom MCP proxy, HIGH): a custom server is sent only its
/// handshake, listing and tool calls. Any other method, a notification the
/// server would act on, or a batch is refused before anything is resolved
/// or forwarded.
#[tokio::test]
async fn a_custom_server_is_never_sent_a_method_outside_the_allowlist() {
    for body in [
        r#"{"jsonrpc":"2.0","id":1,"method":"resources/read","params":{"uri":"file:///x"}}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"prompts/get","params":{"name":"x"}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/roots/list_changed"}"#,
        r#"{"jsonrpc":"2.0","id":4,"result":{}}"#,
        r#"[{"jsonrpc":"2.0","id":1,"method":"tools/list"}]"#,
    ] {
        let service = EgressServiceImpl::new(
            StubSessions::granting(),
            SpyCredentials::at(WIKI),
            SpyGithubTokens::default(),
            SpyForwarder::answering(&[]),
        );
        let error = service
            .proxy(&SessionToken::new("session-token"), wiki(), json_request(body))
            .await
            .expect_err(body);
        assert!(matches!(error, EgressError::Unroutable(_)), "{body}: {error:?}");
        assert!(!service.forward.was_called(), "{body}");
        assert!(service.credentials.asked.lock().expect("lock").is_empty(), "{body}");
    }
}
