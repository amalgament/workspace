//! A direct runner's meta-tools on Macro's server.

use super::*;
use crate::domain::ports::ActorMcpTransport;
use crate::domain::sandbox_tools::{COMPACT_CATALOG_DIRECT, COMPACT_CATALOG_HEADER};
use serde_json::{Value, json};

/// Lists a few of Macro's public tools, as its server would, and records
/// every request.
#[derive(Default)]
struct PublicCatalog(Mutex<Vec<Value>>);

#[async_trait::async_trait]
impl ActorMcpTransport for PublicCatalog {
    async fn exchange(
        &self,
        _: AgentSessionId,
        _: MacroUserIdStr<'static>,
        _: UpstreamCall,
        request: Value,
    ) -> Result<Value, EgressError> {
        self.0.lock().unwrap().push(request.clone());
        if request["method"] == "tools/list" {
            let schema = json!({"type":"object","properties":{"q":{"type":"string"}}});
            Ok(json!({"tools":[
                {"name":"ContentSearch","description":"Search the workspace's content.","inputSchema":schema},
                {"name":"QueryDatabase","description":"Run SQL on a database.","inputSchema":schema},
                {"name":"ListCompanies","description":"List the CRM companies.","inputSchema":schema},
                {"name":"SelfKnowledge","description":"Macro's help about itself.","inputSchema":schema},
                {"name":"MoveToTrash","description":"Move an item to the trash.","inputSchema":schema},
                {"name":"PublishApp","description":"Publish an app at a link.","inputSchema":schema},
                // A deployment whose public server also offers code mode.
                {"name":"ExecuteCode","description":"Run a program against the workspace SDK.","inputSchema":schema},
                {"name":"DescribeCodeTools","description":"Describe the SDK.","inputSchema":schema},
            ]}))
        } else {
            Ok(json!({"content":[{"type":"text","text":"ok"}]}))
        }
    }
}

/// The last `tools/call` that reached the public server.
fn last_call(transport: &PublicCatalog) -> Value {
    transport
        .0
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|request| request["method"] == "tools/call")
        .cloned()
        .expect("a call reached the server")
}

/// Whether any `tools/call` reached the public server.
fn nothing_called(transport: &PublicCatalog) -> bool {
    transport
        .0
        .lock()
        .unwrap()
        .iter()
        .all(|request| request["method"] != "tools/call")
}

fn direct_request(body: &str) -> ProxyRequest {
    let mut request = json_request(body);
    request.headers_mut().insert(
        COMPACT_CATALOG_HEADER,
        http::HeaderValue::from_static(COMPACT_CATALOG_DIRECT),
    );
    request
}

fn service(
    sessions: StubSessions,
    transport: Arc<PublicCatalog>,
) -> EgressServiceImpl<StubSessions, SpyCredentials, SpyGithubTokens, SpyForwarder, RecordingApprovals>
{
    gated(sessions, SpyCredentials::knowing())
        .with_actor_mcp(transport)
        .with_compact_sandbox_catalog(true)
}

async fn call(
    service: &EgressServiceImpl<
        StubSessions,
        SpyCredentials,
        SpyGithubTokens,
        SpyForwarder,
        RecordingApprovals,
    >,
    body: &str,
) -> ProxyResponse {
    service
        .proxy(
            &SessionToken::new("session"),
            EgressTarget::McpServer(McpDestination::Macro),
            direct_request(body),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn a_direct_runner_is_listed_the_starter_set_and_the_meta_tools() {
    let service = service(prompted_by(Some(asker())), Arc::default());
    let response = call(&service, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#).await;
    let tools = body_json(response).await["result"]["tools"].clone();
    let names: Vec<&str> = tools
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "ContentSearch",
            "QueryDatabase",
            "SelfKnowledge",
            "SearchTools",
            "DescribeTool",
            "CallTool"
        ]
    );
    // A starter tool keeps its actor choice; the meta-tools take none.
    assert!(tools[0]["inputSchema"]["properties"]["acting_as"].is_object());
    assert!(tools[5]["inputSchema"]["properties"]["acting_as"].is_null());
}

#[tokio::test]
async fn search_tools_is_answered_from_the_public_catalog() {
    let transport = Arc::new(PublicCatalog::default());
    let service = service(prompted_by(Some(asker())), transport.clone());
    let response = call(
        &service,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"SearchTools","arguments":{"query":"CRM companies"}}}"#,
    )
    .await;
    let result = body_json(response).await;
    assert_eq!(result["id"], 4);
    assert!(result["result"]["isError"].is_null());
    let text = result["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("- ListCompanies:"), "{text}");
    // Only the listing was read; nothing ran.
    let requests = transport.0.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["method"], "tools/list");
}

#[tokio::test]
async fn describe_tool_gives_the_schema_with_the_actor_choice() {
    let service = service(prompted_by(Some(asker())), Arc::default());
    let response = call(
        &service,
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"DescribeTool","arguments":{"name":"ListCompanies"}}}"#,
    )
    .await;
    let text = body_json(response).await["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    let described: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(described["name"], "ListCompanies");
    assert!(described["inputSchema"]["properties"]["acting_as"].is_object());

    let response = call(
        &service,
        r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"DescribeTool","arguments":{"name":"Nope"}}}"#,
    )
    .await;
    assert_eq!(body_json(response).await["result"]["isError"], true);
}

/// `CallTool` becomes a call of the named tool before the actor check: a
/// requester's call runs with their credentials, `acting_as` defaulted to
/// requester and stripped before it goes upstream.
#[tokio::test]
async fn call_tool_runs_the_named_tool_as_the_requester() {
    let transport = Arc::new(PublicCatalog::default());
    let service = service(prompted_by(Some(asker())), transport.clone());
    let response = call(
        &service,
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"CallTool","arguments":{"name":"ListCompanies","arguments":{"q":"x"}}}}"#,
    )
    .await;
    assert_eq!(
        body_json(response).await["result"]["content"][0]["text"],
        "ok"
    );
    // The catalog is read as the owner; the call itself spends the
    // requester's credentials.
    assert_eq!(
        service
            .credentials
            .asked
            .lock()
            .unwrap()
            .last()
            .expect("credentials were asked for")
            .0,
        asker().to_string()
    );
    let sent = last_call(&transport);
    assert_eq!(sent["method"], "tools/call");
    assert_eq!(sent["params"]["name"], "ListCompanies");
    assert_eq!(sent["params"]["arguments"], json!({"q":"x"}));
}

/// A delete through `CallTool` waits for the owner's card exactly as the
/// tool called directly does: the hold sees the real tool.
#[tokio::test]
async fn a_delete_through_call_tool_is_held_as_itself() {
    let service = service(prompted_by(Some(owner())), Arc::default());
    let response = call(
        &service,
        r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"CallTool","arguments":{"name":"MoveToTrash","arguments":{"entity_id":"e1"}}}}"#,
    )
    .await;
    assert_eq!(response.status(), StatusCode::IM_USED);
    let held = service.approvals.held.lock().unwrap();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].2.name, "MoveToTrash");
}

/// Publishing an app through `CallTool` waits for the owner's card in their
/// own turn, before anything is sent, and so does publishing it again after
/// an edit: no approval carries over to the next publish.
#[tokio::test]
async fn publishing_through_call_tool_waits_for_the_owners_card_every_time() {
    let transport = Arc::new(PublicCatalog::default());
    let service = service(prompted_by(Some(owner())), transport.clone());
    let publish = r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"CallTool","arguments":{"name":"PublishApp","arguments":{"appId":"0b9d3c1e-6f1a-4d7e-9a3b-2f5c8e1d4a70"}}}}"#;
    let first = call(&service, publish).await;
    assert_eq!(first.status(), StatusCode::IM_USED);
    let again = call(&service, publish).await;
    assert_eq!(again.status(), StatusCode::IM_USED);
    let held = service.approvals.held.lock().unwrap();
    assert_eq!(held.len(), 2);
    assert!(held.iter().all(|call| call.2.name == "PublishApp"));
    // Held, so nothing reached the public server through the actor path.
    assert!(
        transport
            .0
            .lock()
            .unwrap()
            .iter()
            .all(|request| request["params"]["name"] != "PublishApp")
    );
}

#[tokio::test]
async fn call_tool_naming_nothing_runs_nothing() {
    let transport = Arc::new(PublicCatalog::default());
    let service = service(prompted_by(Some(asker())), transport.clone());
    let response = call(
        &service,
        r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"CallTool","arguments":{"name":"CallTool","arguments":{}}}}"#,
    )
    .await;
    assert_eq!(body_json(response).await["result"]["isError"], true);
    assert!(transport.0.lock().unwrap().is_empty());
}

/// Without the direct header the meta-tool names mean nothing to the
/// egress: they go upstream like any other name, and the listing is the
/// runner's usual one.
#[tokio::test]
async fn without_the_direct_header_nothing_changes() {
    let transport = Arc::new(PublicCatalog::default());
    let service = service(prompted_by(Some(asker())), transport.clone());
    let response = service
        .proxy(
            &SessionToken::new("session"),
            EgressTarget::McpServer(McpDestination::Macro),
            json_request(
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"SearchTools","arguments":{"acting_as":"requester","query":"x"}}}"#,
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        body_json(response).await["result"]["content"][0]["text"],
        "ok"
    );
    assert_eq!(transport.0.lock().unwrap()[0]["params"]["name"], "SearchTools");
}

/// A second description of the same tool in one turn is answered with the
/// call to make, not the schema again.
#[tokio::test]
async fn a_repeat_describe_in_one_turn_says_to_call_the_tool() {
    let service = service(prompted_by(Some(asker())), Arc::default());
    let describe = r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"DescribeTool","arguments":{"name":"ListCompanies"}}}"#;
    let first = body_json(call(&service, describe).await).await;
    let first = first["result"]["content"][0]["text"].as_str().unwrap().to_owned();
    assert!(first.contains("inputSchema"), "{first}");
    let again = body_json(call(&service, describe).await).await;
    let again = again["result"]["content"][0]["text"].as_str().unwrap().to_owned();
    assert!(again.starts_with("You already have ListCompanies's schema"), "{again}");
    assert!(again.contains("CallTool"), "{again}");
    assert!(!again.contains("inputSchema"), "{again}");
}

/// A grant whose token was minted for a managed sandbox, in a turn
/// `prompter` prompted.
fn sandbox_prompted_by(prompter: MacroUserIdStr<'static>) -> StubSessions {
    let StubSessions(Ok(mut grant)) = prompted_by(Some(prompter)) else {
        unreachable!("granting grants");
    };
    grant.origin = SessionOrigin::ManagedSandbox;
    StubSessions(Ok(grant))
}

async fn sandbox_call(
    service: &EgressServiceImpl<
        StubSessions,
        SpyCredentials,
        SpyGithubTokens,
        SpyForwarder,
        RecordingApprovals,
    >,
    body: &str,
) -> ProxyResponse {
    service
        .proxy(
            &SessionToken::new("session"),
            EgressTarget::McpServer(McpDestination::Macro),
            json_request(body),
        )
        .await
        .unwrap()
}

/// The sandboxed coder asks for nothing: its verified token gives it the
/// direct listing (the starter set beside its own core, then the
/// meta-tools), and no code-mode tool is listed.
#[tokio::test]
async fn a_managed_sandbox_is_listed_direct_tools_without_asking() {
    let service = service(sandbox_prompted_by(asker()), Arc::default());
    let response = sandbox_call(&service, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#).await;
    let tools = body_json(response).await["result"]["tools"].clone();
    let names: Vec<&str> = tools
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "ContentSearch",
            "QueryDatabase",
            "SelfKnowledge",
            "SearchTools",
            "DescribeTool",
            "CallTool"
        ]
    );
}

/// The coder's meta-tools are answered and unwrapped as a direct runner's:
/// a search reads the public catalog and a `CallTool` runs the tool it
/// names as the requester; a delete through it is held as itself.
#[tokio::test]
async fn a_managed_sandboxs_meta_tools_reach_the_public_catalog() {
    let transport = Arc::new(PublicCatalog::default());
    let asked = service(sandbox_prompted_by(asker()), transport.clone());
    let response = sandbox_call(
        &asked,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"SearchTools","arguments":{"query":"CRM companies"}}}"#,
    )
    .await;
    let text = body_json(response).await["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(text.starts_with("- ListCompanies:"), "{text}");

    let response = sandbox_call(
        &asked,
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"CallTool","arguments":{"name":"ListCompanies","arguments":{"q":"x"}}}}"#,
    )
    .await;
    assert_eq!(
        body_json(response).await["result"]["content"][0]["text"],
        "ok"
    );
    let sent = last_call(&transport);
    assert_eq!(sent["params"]["name"], "ListCompanies");
    assert_eq!(sent["params"]["arguments"], json!({"q":"x"}));

    let held = service(sandbox_prompted_by(owner()), Arc::default());
    let response = sandbox_call(
        &held,
        r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"CallTool","arguments":{"name":"MoveToTrash","arguments":{"entity_id":"e1"}}}}"#,
    )
    .await;
    assert_eq!(response.status(), StatusCode::IM_USED);
    assert_eq!(held.approvals.held.lock().unwrap()[0].2.name, "MoveToTrash");
}

/// No direct caller (the sandboxed coder, a chat runner) reaches code mode,
/// even where the public server offers it: `CallTool` refuses it, called
/// by name it is refused, `DescribeTool` and `SearchTools` never show it,
/// and nothing reaches the server, whatever the server's own gates would
/// have allowed.
#[tokio::test]
async fn a_direct_caller_never_reaches_code_mode() {
    for caller in ["coder", "runner"] {
        let transport = Arc::new(PublicCatalog::default());
        let service = if caller == "coder" {
            service(sandbox_prompted_by(owner()), transport.clone())
        } else {
            service(prompted_by(Some(owner())), transport.clone())
        };
        let ask = |body: &'static str| {
            let service = &service;
            async move {
                let response = if caller == "coder" {
                    sandbox_call(service, body).await
                } else {
                    call(service, body).await
                };
                body_json(response).await
            }
        };
        for body in [
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"CallTool","arguments":{"name":"ExecuteCode","arguments":{"source":"x"}}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"CallTool","arguments":{"name":" executecode ","arguments":{}}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ExecuteCode","arguments":{"source":"x"}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"CallTool","arguments":{"name":"DescribeCodeTools","arguments":{}}}}"#,
        ] {
            let answer = ask(body).await;
            assert_eq!(answer["result"]["isError"], true, "{caller}: {answer}");
            let text = answer["result"]["content"][0]["text"].as_str().unwrap();
            assert!(text.contains("not available here"), "{caller}: {text}");
        }
        let described = ask(
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"DescribeTool","arguments":{"name":"ExecuteCode"}}}"#,
        )
        .await;
        assert_eq!(described["result"]["isError"], true, "{caller}: {described}");
        let found = ask(
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"SearchTools","arguments":{"query":"run a program against the SDK"}}}"#,
        )
        .await;
        let text = found["result"]["content"][0]["text"].as_str().unwrap();
        assert!(!text.contains("ExecuteCode"), "{caller}: {text}");
        assert!(!text.contains("DescribeCodeTools"), "{caller}: {text}");
        assert!(nothing_called(&transport), "{caller}");
    }
}

/// A `CallTool` runs only a tool of the caller's catalog: one the public
/// listing does not have is refused before anything is sent.
#[tokio::test]
async fn call_tool_runs_only_a_tool_of_the_callers_catalog() {
    let transport = Arc::new(PublicCatalog::default());
    let service = service(sandbox_prompted_by(asker()), transport.clone());
    let response = sandbox_call(
        &service,
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"CallTool","arguments":{"name":"EditPresentation","arguments":{"q":"x"}}}}"#,
    )
    .await;
    let answer = body_json(response).await;
    assert_eq!(answer["result"]["isError"], true, "{answer}");
    assert!(nothing_called(&transport));
}

/// A direct caller calls by name only a tool of its own listing: a plain
/// `tools/call` of a public tool its listing leaves out (even one it could
/// reach through `CallTool`) is refused unsent, for the coder and the chat
/// runner alike; a listed starter tool still runs.
#[tokio::test]
async fn a_direct_caller_calls_by_name_only_its_listed_tools() {
    for caller in ["coder", "runner"] {
        let transport = Arc::new(PublicCatalog::default());
        let service = if caller == "coder" {
            service(sandbox_prompted_by(asker()), transport.clone())
        } else {
            service(prompted_by(Some(asker())), transport.clone())
        };
        let send = |body: &'static str| {
            let service = &service;
            async move {
                let response = if caller == "coder" {
                    sandbox_call(service, body).await
                } else {
                    call(service, body).await
                };
                body_json(response).await
            }
        };

        for body in [
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"ListCompanies","arguments":{"q":"x"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"MoveToTrash","arguments":{"entity_id":"e1"}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"PublishApp","arguments":{}}}"#,
        ] {
            let answer = send(body).await;
            assert_eq!(answer["result"]["isError"], true, "{caller}: {answer}");
            assert!(
                answer["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("is not one of your listed tools"),
                "{caller}: {answer}"
            );
        }
        assert!(nothing_called(&transport), "{caller}");
        assert!(service.approvals.held.lock().unwrap().is_empty(), "{caller}");

        let answer = send(
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"ContentSearch","arguments":{"acting_as":"requester","q":"x"}}}"#,
        )
        .await;
        assert_eq!(answer["result"]["content"][0]["text"], "ok", "{caller}: {answer}");
        assert_eq!(last_call(&transport)["params"]["name"], "ContentSearch", "{caller}");
    }
}

/// A direct caller sends Macro's server one JSON-RPC request at a time:
/// a batch (even one holding a tools/call), a tools/call notification, a
/// response and a body that is not JSON are all refused before anything is
/// sent, since only a single request passes the direct-tool gate. MCP's
/// lifecycle notifications still pass.
#[tokio::test]
async fn a_direct_caller_sends_only_single_requests() {
    for caller in ["coder", "runner"] {
        let transport = Arc::new(PublicCatalog::default());
        let service = if caller == "coder" {
            service(sandbox_prompted_by(asker()), transport.clone())
        } else {
            service(prompted_by(Some(asker())), transport.clone())
        };
        let send = |body: &'static str| {
            let service = &service;
            async move {
                let request = if caller == "coder" {
                    json_request(body)
                } else {
                    direct_request(body)
                };
                service
                    .proxy(
                        &SessionToken::new("session"),
                        EgressTarget::McpServer(McpDestination::Macro),
                        request,
                    )
                    .await
            }
        };

        for body in [
            r#"[{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"ExecuteCode","arguments":{}}}]"#,
            r#"[{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"ListCompanies","arguments":{}}},{"jsonrpc":"2.0","id":2,"method":"tools/list"}]"#,
            r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"ListCompanies","arguments":{}}}"#,
            r#"{"jsonrpc":"2.0","id":null,"method":"tools/call","params":{"name":"ExecuteCode","arguments":{}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"result":{}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call""#,
            "not json",
        ] {
            let refused = send(body).await;
            assert!(
                matches!(refused, Err(EgressError::Unroutable(_))),
                "{caller}: {body} was not refused"
            );
        }
        assert!(nothing_called(&transport), "{caller}");
        assert!(!service.forward.was_called(), "{caller}");

        send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .await
            .expect("a lifecycle notification passes");
        assert!(service.forward.was_called(), "{caller}");
    }
}
