//! The shared route, with the gate and the transport faked: what reaches
//! the gate, what reaches the server, and what the sandbox is handed back.

use super::*;
use crate::domain::approval::HeldCall;
use crate::domain::model::{
    AgentSessionId, BearerToken, EgressTarget, McpDestination, ProxyBody, UpstreamCall,
};
use crate::domain::ports::{ActorMcpTransport, SharedCall};
use agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus;
use agent_session::domain::model::PrompterKind;
use bot_id::BotId;
use http::StatusCode;
use http_body_util::{BodyExt, Empty, Full};
use macro_user_id::user_id::MacroUserIdStr;
use std::sync::Mutex;

/// The server owner's token. The sandbox must never see it.
const OWNER_TOKEN: &str = "mcs-owner-token-41d0";
const UPSTREAM: &str = "https://notes.example.com/mcp";

fn user(email: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email(email).expect("a valid user id")
}

/// The session's owner, with whom the server is shared.
fn grantee() -> MacroUserIdStr<'static> {
    user("grantee@macro.com")
}

/// A teammate who prompts the grantee's session.
fn visitor() -> MacroUserIdStr<'static> {
    user("visitor@macro.com")
}

fn key() -> SharedMcpServerKey {
    SharedMcpServerKey::for_share(uuid::Uuid::from_u128(
        0x0190_b6d2_0000_7000_8000_0000_0000_0002,
    ))
}

fn upstream() -> UpstreamCall {
    UpstreamCall::bearer(
        url::Url::parse(UPSTREAM).expect("url"),
        BearerToken::new(OWNER_TOKEN),
    )
    .expect("an https upstream")
}

struct Sessions(SessionGrant);

impl SessionAuthority for Sessions {
    async fn authorize(&self, _token: &SessionToken) -> Result<SessionGrant, EgressError> {
        Ok(self.0.clone())
    }

    async fn authorize_session(
        &self,
        _session: AgentSessionId,
    ) -> Result<SessionGrant, EgressError> {
        Ok(self.0.clone())
    }
}

/// A session of the grantee's whose running turn `prompter` prompted.
fn session(kind: PrompterKind, prompter: Option<MacroUserIdStr<'static>>) -> Sessions {
    Sessions(SessionGrant {
        session: AgentSessionId::new(),
        owner: grantee(),
        agent: BotId::TEST_A,
        repo: None,
        code_project: None,
        mcp_servers: Vec::new(),
        prompter: Some(crate::domain::model::TurnPrompter {
            kind,
            action_id: agent_runtime_protocol::domain::action::AgentActionId::mint(),
            user: prompter,
            client: None,
        }),
        billing: agent_session::domain::model::SessionBilling::Billable,
        origin: crate::domain::model::SessionOrigin::Other,
        unattended: false,
    })
}

/// Every port the shared route must never touch.
struct Untouched;

impl McpCredentials for Untouched {
    async fn resolve(
        &self,
        _owner: &MacroUserIdStr<'static>,
        _agent: BotId,
        _session: uuid::Uuid,
        _destination: &McpDestination,
    ) -> Result<McpResolution, EgressError> {
        panic!("a shared server never resolves through the owner's own rows")
    }
}

impl GithubTokens for Untouched {
    async fn resolve(
        &self,
        _owner: &MacroUserIdStr<'static>,
        _repo: &crate::domain::model::RepoSlug,
    ) -> Result<UpstreamCall, EgressError> {
        panic!("a shared server mints no git token")
    }
}

impl Forwarder for Untouched {
    async fn forward(&self, _request: ProxyRequest) -> Result<ProxyResponse, EgressError> {
        panic!("a shared server's request is never forwarded as bytes")
    }
}

/// What the gate was asked: (principal, tool, read_only, present).
type Asked = (String, String, bool, bool);

/// The share gate: the server is shared with the grantee and the visitor,
/// and a call is allowed only for someone present (as the real gate rules).
#[derive(Default)]
struct Gate {
    asked: Mutex<Vec<Asked>>,
    finished: Mutex<Vec<bool>>,
    finished_signal: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl SharedServers for Gate {
    async fn listing(
        &self,
        user: &MacroUserIdStr<'static>,
        key: &SharedMcpServerKey,
    ) -> Result<Option<UpstreamCall>, EgressError> {
        let reached = *user == grantee() || *user == visitor();
        Ok((reached && *key == self::key()).then(upstream))
    }

    async fn authorize(
        &self,
        call: SharedCallRequest<'_>,
    ) -> Result<Result<SharedCall, String>, EgressError> {
        self.asked.lock().expect("lock").push((
            call.principal.to_string(),
            call.tool.to_owned(),
            call.read_only,
            call.present,
        ));
        if !call.present {
            return Ok(Err("not present".to_owned()));
        }
        if !call.read_only {
            return Ok(Err("view only".to_owned()));
        }
        Ok(Ok(SharedCall {
            upstream: upstream(),
            use_id: uuid::Uuid::now_v7(),
        }))
    }

    async fn finish(&self, _use_id: uuid::Uuid, succeeded: bool) {
        self.finished.lock().expect("lock").push(succeeded);
        self.finished_signal.notify_one();
    }
}

/// The server behind the transport: lists two tools and answers calls.
#[derive(Default)]
struct Server {
    /// (actor, authorization header, tool and arguments) of every call.
    calls: Mutex<Vec<(String, String, serde_json::Value)>>,
}

#[async_trait::async_trait]
impl ActorMcpTransport for Server {
    async fn exchange(
        &self,
        _session: AgentSessionId,
        actor: MacroUserIdStr<'static>,
        upstream: UpstreamCall,
        request: serde_json::Value,
    ) -> Result<serde_json::Value, EgressError> {
        assert_eq!(upstream.url().as_str(), UPSTREAM);
        match request["method"].as_str() {
            Some("tools/list") => Ok(json!({"tools": [
                {"name": "read_notes", "inputSchema": {"type": "object"},
                 "annotations": {"readOnlyHint": true}},
                {"name": "write_note", "inputSchema": {"type": "object"}},
            ]})),
            Some("tools/call") => {
                let authorization = upstream
                    .authorization()
                    .header_value()?
                    .and_then(|value| value.to_str().ok().map(str::to_owned))
                    .unwrap_or_default();
                self.calls.lock().expect("lock").push((
                    actor.to_string(),
                    authorization,
                    request["params"].clone(),
                ));
                Ok(json!({"content": [{"type": "text", "text": "the notes"}]}))
            }
            other => panic!("unexpected exchange {other:?}"),
        }
    }
}

/// The owner's approval cards: records the tool each one was for and
/// answers every card the same way.
struct Cards {
    held: Mutex<Vec<String>>,
    answer: ToolApprovalStatus,
    /// The approval store is down: every hold fails.
    fails: bool,
}

impl OwnerApprovals for Arc<Cards> {
    async fn hold(&self, _call: HeldCall) -> Result<ProxyResponse, EgressError> {
        panic!("a shared server's calls are held in process")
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
        call: crate::domain::approval::InProcessCall,
    ) -> Result<ToolApprovalStatus, EgressError> {
        self.held.lock().expect("lock").push(call.tool_name);
        if self.fails {
            return Err(EgressError::Unroutable("the approval store is down".into()));
        }
        Ok(self.answer)
    }

    async fn ask_for_program(
        &self,
        _call: crate::domain::approval::InProcessCall,
        _key: serde_json::Value,
    ) -> Result<crate::domain::approval::ProgramAsk, EgressError> {
        panic!("no program asks here")
    }
}

type Service = EgressServiceImpl<Sessions, Untouched, Untouched, Untouched, Arc<Cards>>;

fn service(sessions: Sessions) -> (Service, Arc<Gate>, Arc<Server>) {
    let (service, gate, server, _) = service_answering(sessions, ToolApprovalStatus::Approved);
    (service, gate, server)
}

fn service_answering(
    sessions: Sessions,
    answer: ToolApprovalStatus,
) -> (Service, Arc<Gate>, Arc<Server>, Arc<Cards>) {
    service_with_cards(sessions, answer, false)
}

fn service_with_cards(
    sessions: Sessions,
    answer: ToolApprovalStatus,
    fails: bool,
) -> (Service, Arc<Gate>, Arc<Server>, Arc<Cards>) {
    let gate = Arc::new(Gate::default());
    let server = Arc::new(Server::default());
    let cards = Arc::new(Cards {
        held: Mutex::default(),
        answer,
        fails,
    });
    let service = EgressServiceImpl::new(sessions, Untouched, Untouched, Untouched)
        .with_actor_mcp(server.clone())
        .with_shared_servers(gate.clone())
        .with_owner_approvals(cards.clone());
    (service, gate, server, cards)
}

fn post(body: serde_json::Value) -> ProxyRequest {
    let mut request = http::Request::new(body_of(body.to_string()));
    *request.method_mut() = Method::POST;
    request
}

fn body_of(text: String) -> ProxyBody {
    Full::new(bytes::Bytes::from(text))
        .map_err(|never| match never {})
        .boxed_unsync()
}

fn target() -> EgressTarget {
    EgressTarget::McpServer(McpDestination::Shared(key()))
}

fn call_tool(tool: &str, acting_as: Option<&str>) -> ProxyRequest {
    let mut arguments = json!({"text": "hello"});
    if let Some(actor) = acting_as {
        arguments["acting_as"] = json!(actor);
    }
    post(json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
        "params": {"name": tool, "arguments": arguments}}))
}

async fn text(response: ProxyResponse) -> String {
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    String::from_utf8(bytes.to_vec()).expect("utf-8")
}

async fn send(service: &Service, request: ProxyRequest) -> (StatusCode, String) {
    let response = service
        .proxy(&SessionToken::new("session-token"), target(), request)
        .await
        .expect("answered");
    (response.status(), text(response).await)
}

#[tokio::test]
async fn the_person_who_prompted_the_turn_calls_a_read_tool_through_their_share() {
    let (service, gate, server, cards) = service_answering(
        session(PrompterKind::User, Some(grantee())),
        ToolApprovalStatus::Approved,
    );
    let (status, body) = send(&service, call_tool("read_notes", Some("owner"))).await;
    assert_eq!(status, StatusCode::OK);
    let answer: serde_json::Value = serde_json::from_str(&body).expect("json");
    assert_eq!(answer["id"], 7);
    assert_eq!(answer["result"]["content"][0]["text"], "the notes");

    // The gate decided it: for the grantee, a tool the server marks
    // read-only, with the grantee present.
    assert_eq!(
        *gate.asked.lock().unwrap(),
        vec![(grantee().to_string(), "read_notes".to_owned(), true, true)]
    );
    assert_eq!(*gate.finished.lock().unwrap(), vec![true]);
    // A shared server's tools are outward, so the grantee approved this one.
    assert_eq!(*cards.held.lock().unwrap(), vec!["read_notes".to_owned()]);

    // The server got the owner's token and the tool's own arguments, with
    // the routing field removed; the sandbox got neither token nor address.
    let calls = server.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, grantee().to_string());
    assert_eq!(calls[0].1, format!("Bearer {OWNER_TOKEN}"));
    assert_eq!(calls[0].2["arguments"], json!({"text": "hello"}));
    assert!(!body.contains(OWNER_TOKEN));
    assert!(!body.contains("notes.example.com"));
}

#[tokio::test]
async fn a_declined_card_sends_nothing_and_closes_the_use() {
    let (service, gate, server, cards) = service_answering(
        session(PrompterKind::User, Some(grantee())),
        ToolApprovalStatus::Denied,
    );
    let (_, body) = send(&service, call_tool("read_notes", Some("owner"))).await;
    assert!(body.contains("declined"), "{body}");
    assert_eq!(*cards.held.lock().unwrap(), vec!["read_notes".to_owned()]);
    assert_eq!(*gate.finished.lock().unwrap(), vec![false]);
    assert!(server.calls.lock().unwrap().is_empty(), "nothing was sent");
}

/// The share already recorded the use as pending when the card was asked
/// for: a failed approval closes it as not run instead of leaving it open.
#[tokio::test]
async fn an_approval_error_closes_the_pending_use_and_sends_nothing() {
    let (service, gate, server, _) = service_with_cards(
        session(PrompterKind::User, Some(grantee())),
        ToolApprovalStatus::Approved,
        true,
    );
    let result = service
        .proxy(
            &SessionToken::new("session-token"),
            target(),
            call_tool("read_notes", Some("owner")),
        )
        .await;
    assert!(result.is_err(), "the approval error reaches the caller");
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        gate.finished_signal.notified(),
    )
    .await
    .expect("the pending use was closed");
    assert_eq!(*gate.finished.lock().unwrap(), vec![false]);
    assert!(server.calls.lock().unwrap().is_empty(), "nothing was sent");
}

#[tokio::test]
async fn a_tool_the_server_does_not_mark_read_only_reaches_the_gate_as_a_write() {
    let (service, gate, server) = service(session(PrompterKind::User, Some(grantee())));
    for tool in ["write_note", "not_listed_at_all"] {
        let (_, body) = send(&service, call_tool(tool, Some("requester"))).await;
        assert!(body.contains("view only"), "{body}");
    }
    assert_eq!(
        *gate.asked.lock().unwrap(),
        vec![
            (grantee().to_string(), "write_note".to_owned(), false, true),
            (
                grantee().to_string(),
                "not_listed_at_all".to_owned(),
                false,
                true
            ),
        ]
    );
    assert!(server.calls.lock().unwrap().is_empty(), "nothing was sent");
}

#[tokio::test]
async fn a_turn_nobody_prompted_is_refused_by_the_gate_and_never_sent() {
    // A routine's turn (a system prompt), a bot acting for nobody, and a
    // malformed system turn that still names a user.
    for sessions in [
        session(PrompterKind::System, None),
        session(PrompterKind::User, None),
        session(PrompterKind::System, Some(grantee())),
    ] {
        let (service, gate, server) = service(sessions);
        let (_, body) = send(&service, call_tool("read_notes", Some("owner"))).await;
        assert!(body.contains("not present"), "{body}");
        assert_eq!(
            *gate.asked.lock().unwrap(),
            vec![(grantee().to_string(), "read_notes".to_owned(), true, false)]
        );
        assert!(server.calls.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn a_visitor_uses_only_their_own_share_never_the_session_owners() {
    // Somebody else prompted the grantee's session. Choosing the owner
    // would spend the grantee's share with the grantee not there.
    let (service, gate, server) = service(session(PrompterKind::User, Some(visitor())));
    let (_, body) = send(&service, call_tool("read_notes", Some("owner"))).await;
    assert!(body.contains("not present"), "{body}");
    assert!(server.calls.lock().unwrap().is_empty());

    // Choosing themselves uses the share that reaches them.
    let (_, body) = send(&service, call_tool("read_notes", Some("requester"))).await;
    assert!(body.contains("the notes"), "{body}");
    assert_eq!(
        *gate.asked.lock().unwrap(),
        vec![
            (grantee().to_string(), "read_notes".to_owned(), true, false),
            (visitor().to_string(), "read_notes".to_owned(), true, true),
        ]
    );
    assert_eq!(server.calls.lock().unwrap()[0].0, visitor().to_string());
}

#[tokio::test]
async fn a_call_that_names_no_actor_never_reaches_the_gate() {
    let (service, gate, server) = service(session(PrompterKind::User, Some(grantee())));
    let (_, body) = send(&service, call_tool("read_notes", None)).await;
    assert!(body.contains("Choose acting_as"), "{body}");
    assert!(gate.asked.lock().unwrap().is_empty());
    assert!(server.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn listing_shows_the_servers_tools_with_the_actor_field_and_nothing_of_the_owners() {
    let (service, gate, _) = service(session(PrompterKind::User, Some(grantee())));
    let (status, body) = send(
        &service,
        post(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let answer: serde_json::Value = serde_json::from_str(&body).expect("json");
    let tools = answer["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 2);
    for tool in tools {
        assert!(
            tool["inputSchema"]["required"]
                .as_array()
                .is_some_and(|required| required.contains(&json!("acting_as"))),
            "{tool}"
        );
    }
    assert!(!body.contains(OWNER_TOKEN));
    assert!(
        gate.asked.lock().unwrap().is_empty(),
        "listing runs nothing"
    );
}

#[tokio::test]
async fn a_key_that_is_not_shared_with_the_session_owner_lists_nothing_and_runs_nothing() {
    let (service, gate, server) = service(session(PrompterKind::User, Some(grantee())));
    let other = EgressTarget::McpServer(McpDestination::Shared(SharedMcpServerKey::for_share(
        uuid::Uuid::now_v7(),
    )));
    let listed = service
        .proxy(
            &SessionToken::new("session-token"),
            other.clone(),
            post(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})),
        )
        .await
        .expect("answered");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&text(listed).await).expect("json")["result"]["tools"],
        json!([])
    );
    let called = service
        .proxy(
            &SessionToken::new("session-token"),
            other,
            call_tool("read_notes", Some("owner")),
        )
        .await
        .expect("answered");
    assert!(
        text(called)
            .await
            .contains("This server is no longer shared with you.")
    );
    assert!(gate.asked.lock().unwrap().is_empty());
    assert!(server.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn only_the_handshake_listing_and_single_tool_calls_are_taken() {
    let (service, gate, server) = service(session(PrompterKind::User, Some(grantee())));

    // The handshake is answered here; nothing goes upstream for it.
    let (status, body) = send(
        &service,
        post(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
            "params": {"protocolVersion": "2025-03-26"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("2025-03-26"), "{body}");
    let (status, _) = send(
        &service,
        post(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);

    // Any other method is refused, so nothing of the owner's can be read
    // around the gate.
    for method in [
        "resources/read",
        "prompts/get",
        "resources/list",
        "completion/complete",
    ] {
        let (_, body) = send(
            &service,
            post(json!({"jsonrpc": "2.0", "id": 3, "method": method, "params": {}})),
        )
        .await;
        assert!(body.contains("-32601"), "{method}: {body}");
    }

    // A batch is refused whole, and so is anything that is not a POST.
    let batch = service
        .proxy(
            &SessionToken::new("session-token"),
            target(),
            post(json!([{"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "read_notes", "arguments": {"acting_as": "owner"}}}])),
        )
        .await;
    assert!(matches!(batch, Err(EgressError::Unroutable(_))));
    for method in [Method::GET, Method::DELETE] {
        let mut request =
            http::Request::new(Empty::new().map_err(|never| match never {}).boxed_unsync());
        *request.method_mut() = method;
        let (status, _) = send(&service, request).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    }
    assert!(gate.asked.lock().unwrap().is_empty());
    assert!(server.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_proxy_without_the_gate_refuses_every_shared_call() {
    let service: Service = EgressServiceImpl::new(
        session(PrompterKind::User, Some(grantee())),
        Untouched,
        Untouched,
        Untouched,
    )
    .with_actor_mcp(Arc::new(Server::default()))
    .with_owner_approvals(Arc::new(Cards {
        held: Mutex::default(),
        answer: ToolApprovalStatus::Approved,
        fails: false,
    }));
    let (_, body) = send(&service, call_tool("read_notes", Some("owner"))).await;
    assert!(
        body.contains("Shared servers are not available here."),
        "{body}"
    );
}
