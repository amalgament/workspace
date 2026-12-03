use super::*;
use crate::domain::ports::ActorMcpTransport;
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Default)]
struct ActorTransport(Mutex<Vec<Value>>);

#[async_trait::async_trait]
impl ActorMcpTransport for ActorTransport {
    async fn exchange(
        &self,
        _: AgentSessionId,
        _: MacroUserIdStr<'static>,
        _: UpstreamCall,
        request: Value,
    ) -> Result<Value, EgressError> {
        self.0.lock().unwrap().push(request.clone());
        if request["method"] == "tools/list" {
            Ok(
                json!({"tools":[{"name":"list_issues","inputSchema":{"type":"object","properties":{"q":{"type":"string"}},"required":["q"]}}]}),
            )
        } else {
            Ok(json!({"content":[{"type":"text","text":"ok"}]}))
        }
    }
}

#[tokio::test]
async fn requester_credentials_are_used_and_actor_is_never_forwarded() {
    let asker = MacroUserIdStr::try_from_email("asker@example.com").unwrap();
    let transport = Arc::new(ActorTransport::default());
    let service = gated(prompted_by(Some(asker.clone())), SpyCredentials::knowing())
        .with_actor_mcp(transport.clone());
    let request = json_request(
        r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"list_issues","arguments":{"acting_as":"requester","q":"x"}}}"#,
    );
    let response = service
        .proxy(
            &SessionToken::new("session"),
            EgressTarget::McpServer(McpDestination::Connected(
                McpServerSlug::parse("linear").unwrap(),
            )),
            request,
        )
        .await
        .unwrap();
    assert_eq!(
        body_json(response).await["result"]["content"][0]["text"],
        "ok"
    );
    assert_eq!(
        service.credentials.asked.lock().unwrap()[0].0,
        asker.to_string()
    );
    assert_eq!(
        transport.0.lock().unwrap()[0]["params"]["arguments"],
        json!({"q":"x"})
    );
    assert!(service.approvals.held.lock().unwrap().is_empty());
    assert!(!service.forward.was_called());
}

#[tokio::test]
async fn choosing_owner_still_holds_the_call_without_executing_it() {
    let transport = Arc::new(ActorTransport::default());
    let service = gated(
        prompted_by(Some(
            MacroUserIdStr::try_from_email("asker@example.com").unwrap(),
        )),
        SpyCredentials::knowing(),
    )
    .with_actor_mcp(transport.clone());
    let request = json_request(
        r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"list_issues","arguments":{"acting_as":"owner","q":"x"}}}"#,
    );
    let response = service
        .proxy(
            &SessionToken::new("session"),
            EgressTarget::McpServer(McpDestination::Macro),
            request,
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::IM_USED);
    assert_eq!(
        service.credentials.asked.lock().unwrap()[0].0,
        owner().to_string()
    );
    assert_eq!(service.approvals.held.lock().unwrap().len(), 1);
    assert!(transport.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn missing_selection_and_missing_requester_never_resolve_credentials() {
    let transport = Arc::new(ActorTransport::default());
    let service =
        gated(prompted_by(None), SpyCredentials::knowing()).with_actor_mcp(transport.clone());
    for arguments in [
        json!({}),
        json!({"acting_as":"requester"}),
        json!({"acting_as":"other@example.com"}),
    ] {
        let request = json_request(&json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"list_issues","arguments":arguments}}).to_string());
        let response = service
            .proxy(
                &SessionToken::new("session"),
                EgressTarget::McpServer(McpDestination::Macro),
                request,
            )
            .await
            .unwrap();
        assert_eq!(body_json(response).await["result"]["isError"], true);
    }
    assert!(service.credentials.asked.lock().unwrap().is_empty());
    assert!(transport.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn missing_requester_connection_offers_connect_without_owner_fallback() {
    let asker = MacroUserIdStr::try_from_email("asker@example.com").unwrap();
    let transport = Arc::new(ActorTransport::default());
    let service = gated(
        prompted_by(Some(asker.clone())),
        SpyCredentials::unconnected(),
    )
    .with_actor_mcp(transport.clone());
    let request = json_request(
        r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"list_issues","arguments":{"acting_as":"requester"}}}"#,
    );
    let response = service
        .proxy(
            &SessionToken::new("session"),
            EgressTarget::McpServer(McpDestination::Connected(
                McpServerSlug::parse("linear").unwrap(),
            )),
            request,
        )
        .await
        .unwrap();
    let result = body_json(response).await;
    assert_eq!(result["result"]["isError"], true);
    assert!(
        result["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("<m-connect-app>")
    );
    assert_eq!(service.credentials.asked.lock().unwrap().len(), 1);
    assert_eq!(
        service.credentials.asked.lock().unwrap()[0].0,
        asker.to_string()
    );
    assert!(service.approvals.held.lock().unwrap().is_empty());
    assert!(transport.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn deferred_mcp_catalog_requires_an_actor_without_changing_provider_arguments() {
    let transport = Arc::new(ActorTransport::default());
    let service =
        gated(prompted_by(Some(owner())), SpyCredentials::knowing()).with_actor_mcp(transport);
    let response = service
        .proxy(
            &SessionToken::new("session"),
            EgressTarget::McpServer(McpDestination::Macro),
            json_request(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#),
        )
        .await
        .unwrap();
    let result = body_json(response).await;
    assert_eq!(
        result["result"]["tools"][0]["inputSchema"]["required"],
        json!(["q", "acting_as"])
    );
}

struct TurnChanges(std::sync::atomic::AtomicUsize);

impl SessionAuthority for TurnChanges {
    async fn authorize(&self, _: &SessionToken) -> Result<SessionGrant, EgressError> {
        let StubSessions(Ok(mut grant)) = prompted_by(Some(asker())) else {
            unreachable!()
        };
        if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            grant.prompter.as_mut().unwrap().action_id =
                agent_runtime_protocol::domain::action::AgentActionId::from_uuid(
                    macro_uuid::Uuid::from_u128(1),
                );
        }
        Ok(grant)
    }

    async fn authorize_session(&self, _: AgentSessionId) -> Result<SessionGrant, EgressError> {
        self.authorize(&SessionToken::new("unused")).await
    }
}

struct Approve;
impl OwnerApprovals for Approve {
    async fn hold(&self, call: HeldCall) -> Result<ProxyResponse, EgressError> {
        (call.forward)(call.request).await
    }
    async fn withdraw(&self, _: AgentSessionId, _: &Value) -> Result<(), EgressError> {
        Ok(())
    }
    async fn hold_in_process(
        &self,
        _: crate::domain::approval::InProcessCall,
    ) -> Result<agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus, EgressError>
    {
        Ok(agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus::Approved)
    }
    async fn ask_for_program(
        &self,
        _: crate::domain::approval::InProcessCall,
        _: Value,
    ) -> Result<crate::domain::approval::ProgramAsk, EgressError> {
        Ok(crate::domain::approval::ProgramAsk::Approved)
    }
}

#[tokio::test]
async fn an_owner_approval_cannot_execute_after_the_original_turn_is_superseded() {
    let service = EgressServiceImpl::new(
        TurnChanges(std::sync::atomic::AtomicUsize::new(0)),
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    )
    .with_owner_approvals(Approve)
    .with_actor_mcp(Arc::new(ActorTransport::default()));
    let response = service.proxy(&SessionToken::new("session"), EgressTarget::McpServer(McpDestination::Macro), json_request(r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"ListEmails","arguments":{"acting_as":"owner"}}}"#)).await.unwrap();
    assert_eq!(body_json(response).await["result"]["isError"], true);
    assert!(!service.forward.was_called());
}

/// Macro's own tools write as the agent the session row is bound to. A bot
/// the agent names in its arguments never reaches the credential.
#[tokio::test]
async fn macro_tools_are_attributed_to_the_sessions_agent_not_one_the_caller_names() {
    let StubSessions(Ok(mut grant)) = prompted_by(Some(asker())) else {
        unreachable!("granting grants");
    };
    grant.agent = BotId::TEST_B;
    let transport = Arc::new(ActorTransport::default());
    let service =
        gated(StubSessions(Ok(grant)), SpyCredentials::knowing()).with_actor_mcp(transport.clone());
    let request = json_request(
        &json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"Comment","arguments":{
            "acting_as":"requester",
            "bot_id": BotId::TEST_A.to_string(),
            "agent_id": BotId::TEST_A.to_string(),
        }}})
        .to_string(),
    );

    let response = service
        .proxy(
            &SessionToken::new("session"),
            EgressTarget::McpServer(McpDestination::Macro),
            request,
        )
        .await
        .unwrap();

    assert_eq!(
        body_json(response).await["result"]["content"][0]["text"],
        "ok"
    );
    assert_eq!(*service.credentials.agents.lock().unwrap(), [BotId::TEST_B]);
    assert_eq!(
        service.credentials.asked.lock().unwrap()[0].0,
        asker().to_string()
    );
}

#[tokio::test]
async fn an_in_process_call_spends_the_settled_account_without_holding() {
    let asker = MacroUserIdStr::try_from_email("asker@example.com").unwrap();
    let transport = Arc::new(ActorTransport::default());
    let service = gated(prompted_by(Some(asker.clone())), SpyCredentials::knowing())
        .with_actor_mcp(transport.clone());
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();

    let result = service
        .exchange_as(
            &grant,
            &asker,
            &McpDestination::Connected(McpServerSlug::parse("linear").unwrap()),
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_issues","arguments":{"q":"x"}}}),
        )
        .await
        .unwrap();

    assert_eq!(result, json!({"content":[{"type":"text","text":"ok"}]}));
    assert_eq!(
        service.credentials.asked.lock().unwrap()[0].0,
        asker.to_string()
    );
    assert_eq!(
        transport.0.lock().unwrap()[0]["params"]["arguments"],
        json!({"q":"x"})
    );
    assert!(service.approvals.held.lock().unwrap().is_empty());
    assert!(!service.forward.was_called());
}

#[tokio::test]
async fn an_in_process_listing_reads_the_owner_catalog_and_an_unconnected_call_offers_connect() {
    let asker = MacroUserIdStr::try_from_email("asker@example.com").unwrap();
    let transport = Arc::new(ActorTransport::default());
    let service = gated(
        prompted_by(Some(asker.clone())),
        SpyCredentials::unconnected(),
    )
    .with_actor_mcp(transport.clone());
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    let linear = McpDestination::Connected(McpServerSlug::parse("linear").unwrap());

    let listing = service
        .exchange_as(
            &grant,
            &asker,
            &linear,
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        )
        .await
        .unwrap();
    let call = service
        .exchange_as(
            &grant,
            &asker,
            &linear,
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_issues","arguments":{}}}),
        )
        .await
        .unwrap();

    assert_eq!(listing["tools"][0]["name"], "list_issues");
    assert_eq!(call["isError"], true);
    assert!(
        call["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("<m-connect-app>")
    );
    let asked = service.credentials.asked.lock().unwrap();
    assert_eq!(asked[0].0, owner().to_string());
    assert_eq!(asked[1].0, asker.to_string());
    assert_eq!(transport.0.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_in_process_exchange_never_reaches_macro_or_preview() {
    let transport = Arc::new(ActorTransport::default());
    let service =
        gated(prompted_by(None), SpyCredentials::knowing()).with_actor_mcp(transport.clone());
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();

    for destination in [McpDestination::Macro, McpDestination::Preview] {
        let refused = service
            .exchange_as(
                &grant,
                &owner(),
                &destination,
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            )
            .await;
        assert!(matches!(refused, Err(EgressError::Unroutable(_))));
    }
    assert!(service.credentials.asked.lock().unwrap().is_empty());
    assert!(transport.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_in_process_owner_call_in_the_owners_turn_is_not_held() {
    let transport = Arc::new(ActorTransport::default());
    let service = gated(prompted_by(Some(owner())), SpyCredentials::knowing())
        .with_actor_mcp(transport.clone());
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();

    let result = service
        .exchange_as(
            &grant,
            &owner(),
            &McpDestination::Connected(McpServerSlug::parse("linear").unwrap()),
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_issues","arguments":{"q":"x"}}}),
        )
        .await
        .unwrap();

    assert_eq!(result, json!({"content":[{"type":"text","text":"ok"}]}));
    assert!(service.approvals.held_in_process.lock().unwrap().is_empty());
    assert_eq!(transport.0.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_in_process_drive_write_in_the_owners_turn_runs_only_once_they_approve() {
    let transport = Arc::new(ActorTransport::default());
    let service = gated(prompted_by(Some(owner())), SpyCredentials::knowing())
        .with_actor_mcp(transport.clone());
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    let drive = McpDestination::Connected(McpServerSlug::parse("google_drive").unwrap());
    let call = |name: &str| json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":{"fileId":"f"}}});

    let refused = service
        .exchange_as(&grant, &owner(), &drive, call("update_file"))
        .await
        .unwrap();
    assert_eq!(refused["isError"], true, "nobody approved it in time");
    assert!(
        transport.0.lock().unwrap().is_empty(),
        "nothing reached Drive"
    );

    *service.approvals.answer.lock().unwrap() =
        Some(agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus::Approved);
    service
        .exchange_as(&grant, &owner(), &drive, call("update_file"))
        .await
        .unwrap();
    service
        .exchange_as(&grant, &owner(), &drive, call("googledrive_find_file"))
        .await
        .unwrap();

    let held = service.approvals.held_in_process.lock().unwrap();
    assert_eq!(held.len(), 2, "both writes asked, the read did not");
    assert!(held.iter().all(|call| call.tool_name == "update_file"));
    assert_eq!(held[0].prompter.acting_user(), Some(&owner()));
    let calls = transport
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request["method"] == "tools/call")
        .count();
    assert_eq!(calls, 2);
}

#[tokio::test]
async fn an_in_process_owner_call_in_someone_elses_turn_runs_once_the_owner_approves() {
    let asker = MacroUserIdStr::try_from_email("asker@example.com").unwrap();
    let transport = Arc::new(ActorTransport::default());
    let service = gated(prompted_by(Some(asker.clone())), SpyCredentials::knowing())
        .with_actor_mcp(transport.clone());
    *service.approvals.answer.lock().unwrap() =
        Some(agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus::Approved);
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();

    let result = service
        .exchange_as(
            &grant,
            &owner(),
            &McpDestination::Connected(McpServerSlug::parse("linear").unwrap()),
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_issues","arguments":{"q":"x"}}}),
        )
        .await
        .unwrap();

    assert_eq!(result, json!({"content":[{"type":"text","text":"ok"}]}));
    let held = service.approvals.held_in_process.lock().unwrap();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].server_slug, "linear");
    assert_eq!(held[0].tool_name, "list_issues");
    assert_eq!(held[0].arguments, json!({"q":"x"}));
    assert_eq!(held[0].owner, owner());
    assert_eq!(held[0].prompter.acting_user(), Some(&asker));
    assert_eq!(transport.0.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_in_process_owner_call_the_owner_declines_never_runs() {
    let asker = MacroUserIdStr::try_from_email("asker@example.com").unwrap();
    let transport = Arc::new(ActorTransport::default());
    let service = gated(prompted_by(Some(asker)), SpyCredentials::knowing())
        .with_actor_mcp(transport.clone());
    *service.approvals.answer.lock().unwrap() =
        Some(agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus::Denied);
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();

    let result = service
        .exchange_as(
            &grant,
            &owner(),
            &McpDestination::Connected(McpServerSlug::parse("linear").unwrap()),
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_issues","arguments":{"q":"x"}}}),
        )
        .await
        .unwrap();

    assert_eq!(result["isError"], true);
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("declined this call")
    );
    assert_eq!(service.approvals.held_in_process.lock().unwrap().len(), 1);
    assert!(transport.0.lock().unwrap().is_empty());
}

/// A call on a connected app, as a program's `tool.call(args)` sends it.
fn app_call(name: &str) -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":{"name":"site","private":true}}})
}

#[tokio::test]
async fn a_read_on_an_app_approved_this_turn_does_not_ask_again_but_a_write_does() {
    let transport = Arc::new(ActorTransport::default());
    let service = gated(prompted_by(Some(asker())), SpyCredentials::knowing())
        .with_actor_mcp(transport.clone());
    *service.approvals.answer.lock().unwrap() =
        Some(agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus::Approved);
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    let github = McpDestination::Connected(McpServerSlug::parse("github").unwrap());
    let linear = McpDestination::Connected(McpServerSlug::parse("linear").unwrap());

    for tool in [
        "github_get_the_authenticated_user",
        "github_create_a_repository_for_the_authenticated_user",
        "github_get_a_repository",
        "GITHUB_LIST_REPOSITORY_ISSUES",
        "github_get_or_create_label",
        "github_create_an_issue",
    ] {
        service
            .exchange_as(&grant, &owner(), &github, app_call(tool))
            .await
            .unwrap();
    }
    service
        .exchange_as(&grant, &owner(), &linear, app_call("list_issues"))
        .await
        .unwrap();

    let held: Vec<String> = service
        .approvals
        .held_in_process
        .lock()
        .unwrap()
        .iter()
        .map(|call| call.tool_name.clone())
        .collect();
    assert_eq!(
        held,
        [
            // Nothing on the app was approved yet, so even a read asks.
            "github_get_the_authenticated_user",
            "github_create_a_repository_for_the_authenticated_user",
            // A name with a write word is a write.
            "github_get_or_create_label",
            "github_create_an_issue",
            // Another app was never approved in this turn.
            "list_issues",
        ]
    );
    let calls = transport
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request["method"] == "tools/call")
        .count();
    assert_eq!(calls, 7, "every call ran");
}

#[tokio::test]
async fn a_refusal_or_another_turn_never_spares_a_read() {
    let transport = Arc::new(ActorTransport::default());
    let service =
        gated(prompted_by(None), SpyCredentials::knowing()).with_actor_mcp(transport.clone());
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    let github = McpDestination::Connected(McpServerSlug::parse("github").unwrap());

    // Declined: the next read on the app still asks.
    *service.approvals.answer.lock().unwrap() =
        Some(agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus::Denied);
    service
        .exchange_as(
            &grant,
            &owner(),
            &github,
            app_call("github_create_a_repository"),
        )
        .await
        .unwrap();
    *service.approvals.answer.lock().unwrap() =
        Some(agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus::Approved);
    service
        .exchange_as(
            &grant,
            &owner(),
            &github,
            app_call("github_get_a_repository"),
        )
        .await
        .unwrap();

    // Approved in one turn, asked again in the next.
    let mut next_turn = grant.clone();
    if let Some(prompter) = next_turn.prompter.as_mut() {
        prompter.action_id = agent_runtime_protocol::domain::action::AgentActionId::mint();
    }
    service
        .exchange_as(
            &next_turn,
            &owner(),
            &github,
            app_call("github_get_a_repository"),
        )
        .await
        .unwrap();

    assert_eq!(service.approvals.held_in_process.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn a_programs_call_asks_without_waiting_and_runs_once_approved() {
    let transport = Arc::new(ActorTransport::default());
    let service = gated(prompted_by(Some(asker())), SpyCredentials::knowing())
        .with_actor_mcp(transport.clone());
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    let github = McpDestination::Connected(McpServerSlug::parse("github").unwrap());
    let create = || app_call("github_create_a_repository");

    // Not approved yet: the program hears it waits, and nothing ran.
    let waiting = service
        .exchange_within(&grant, &owner(), &github, create(), Duration::from_secs(20))
        .await
        .unwrap();
    assert_eq!(waiting["isError"], true);
    assert!(waiting["content"][0]["text"].as_str().unwrap().starts_with(
        "Waiting for owner@macro.com to approve github_create_a_repository \
             (name: site, private: true). Nothing ran."
    ));
    assert!(transport.0.lock().unwrap().is_empty(), "nothing ran");

    // Approved: the rerun runs.
    *service.approvals.program_answer.lock().unwrap() =
        Some(crate::domain::approval::ProgramAsk::Approved);
    let ran = service
        .exchange_within(&grant, &owner(), &github, create(), Duration::from_secs(20))
        .await
        .unwrap();
    assert_eq!(ran, json!({"content":[{"type":"text","text":"ok"}]}));

    // Both asks named the same call in the same turn.
    let keys = service.approvals.program_keys.lock().unwrap().clone();
    let turn = grant.prompter.as_ref().unwrap().action_id;
    let expected = crate::domain::approval::program_call_key(
        turn,
        "github",
        "github_create_a_repository",
        &json!({"name":"site","private":true}),
    );
    assert_eq!(keys, [expected.clone(), expected]);
    let held = service.approvals.held_in_process.lock().unwrap();
    assert_eq!(held[0].wait, Some(Duration::from_secs(20)));
}

/// Lists one app's tools with the annotations its server gives them, and
/// answers every call.
#[derive(Default)]
struct AnnotatedTransport(Mutex<Vec<Value>>);

#[async_trait::async_trait]
impl ActorMcpTransport for AnnotatedTransport {
    async fn exchange(
        &self,
        _: AgentSessionId,
        _: MacroUserIdStr<'static>,
        _: UpstreamCall,
        request: Value,
    ) -> Result<Value, EgressError> {
        self.0.lock().unwrap().push(request.clone());
        if request["method"] == "tools/list" {
            return Ok(json!({"tools": [
                {"name": "github_preview_merge", "annotations": {"readOnlyHint": true}},
                {"name": "github_get_a_repository", "annotations": {"readOnlyHint": false}},
            ]}));
        }
        Ok(json!({"content":[{"type":"text","text":"ok"}]}))
    }
}

#[tokio::test]
async fn only_a_known_read_skips_a_card_after_an_approval() {
    let transport = Arc::new(AnnotatedTransport::default());
    let service = gated(prompted_by(Some(asker())), SpyCredentials::knowing())
        .with_actor_mcp(transport.clone());
    *service.approvals.answer.lock().unwrap() =
        Some(agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus::Approved);
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    let github = McpDestination::Connected(McpServerSlug::parse("github").unwrap());

    for tool in [
        "github_create_a_repository",
        // Its server says it only reads, but it is not a known read.
        "github_preview_merge",
        // A known read, but its server says it writes.
        "github_get_a_repository",
    ] {
        service
            .exchange_as(&grant, &owner(), &github, app_call(tool))
            .await
            .unwrap();
    }

    let held: Vec<String> = service
        .approvals
        .held_in_process
        .lock()
        .unwrap()
        .iter()
        .map(|call| call.tool_name.clone())
        .collect();
    assert_eq!(
        held,
        [
            "github_create_a_repository",
            "github_preview_merge",
            "github_get_a_repository"
        ]
    );
}

/// Lists three of Macro's tools: two of a managed sandbox's core, one not.
#[derive(Default)]
struct MacroCatalogTransport(Mutex<Vec<Value>>);

#[async_trait::async_trait]
impl ActorMcpTransport for MacroCatalogTransport {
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
                {"name":"ContentSearch","inputSchema":schema},
                {"name":"EditPresentation","inputSchema":schema},
                {"name":"SelfKnowledge","inputSchema":schema},
            ]}))
        } else {
            Ok(json!({"content":[{"type":"text","text":"ok"}]}))
        }
    }
}

/// A grant whose token was minted `origin`, in a turn the asker prompted.
fn minted(origin: SessionOrigin) -> StubSessions {
    let StubSessions(Ok(mut grant)) = prompted_by(Some(asker())) else {
        unreachable!("granting grants");
    };
    grant.origin = origin;
    StubSessions(Ok(grant))
}

async fn listed_names(
    origin: SessionOrigin,
    compact: bool,
    destination: McpDestination,
) -> Vec<String> {
    let service = gated(minted(origin), SpyCredentials::knowing())
        .with_actor_mcp(Arc::new(MacroCatalogTransport::default()))
        .with_compact_sandbox_catalog(compact);
    let response = service
        .proxy(
            &SessionToken::new("session"),
            EgressTarget::McpServer(destination),
            json_request(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#),
        )
        .await
        .unwrap();
    body_json(response).await["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn a_managed_sandbox_lists_only_the_core_of_macros_tools() {
    assert_eq!(
        listed_names(SessionOrigin::ManagedSandbox, true, McpDestination::Macro).await,
        [
            "ContentSearch",
            "SelfKnowledge",
            "SearchTools",
            "DescribeTool",
            "CallTool"
        ]
    );
}

#[tokio::test]
async fn every_other_listing_keeps_the_full_catalog() {
    let everything = ["ContentSearch", "EditPresentation", "SelfKnowledge"];
    // An external runtime, an in-process agent, or a token minted before origins.
    assert_eq!(
        listed_names(SessionOrigin::Other, true, McpDestination::Macro).await,
        everything
    );
    // A deployment whose sessions have no code mode to reach the rest.
    assert_eq!(
        listed_names(SessionOrigin::ManagedSandbox, false, McpDestination::Macro).await,
        everything
    );
    // A connected app's tools are the app's, not Macro's.
    assert_eq!(
        listed_names(
            SessionOrigin::ManagedSandbox,
            true,
            McpDestination::Connected(McpServerSlug::parse("linear").unwrap()),
        )
        .await,
        everything
    );
}

#[tokio::test]
async fn a_managed_sandbox_listing_keeps_the_actor_choice_on_owner_tools() {
    let service = gated(
        minted(SessionOrigin::ManagedSandbox),
        SpyCredentials::knowing(),
    )
    .with_actor_mcp(Arc::new(MacroCatalogTransport::default()))
    .with_compact_sandbox_catalog(true);
    let response = service
        .proxy(
            &SessionToken::new("session"),
            EgressTarget::McpServer(McpDestination::Macro),
            json_request(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#),
        )
        .await
        .unwrap();
    let tools = body_json(response).await["result"]["tools"].clone();
    assert_eq!(tools[0]["name"], "ContentSearch");
    assert!(tools[0]["inputSchema"]["properties"]["acting_as"].is_object());
    // Macro's help about itself spends nobody's access.
    assert_eq!(tools[1]["name"], "SelfKnowledge");
    assert!(tools[1]["inputSchema"]["properties"]["acting_as"].is_null());
}

/// A managed sandbox calls by name only a tool it was listed (Security review,
/// 2026-11-27): one its listing left out is refused unsent, so every other
/// public tool goes through `CallTool` and its catalog check; a listed core
/// tool still runs through the same actor resolution.
#[tokio::test]
async fn a_managed_sandbox_calls_by_name_only_a_tool_it_was_listed() {
    let transport = Arc::new(MacroCatalogTransport::default());
    let service = gated(
        minted(SessionOrigin::ManagedSandbox),
        SpyCredentials::knowing(),
    )
    .with_actor_mcp(transport.clone())
    .with_compact_sandbox_catalog(true);
    let call = |name: &str| {
        json_request(&format!(
            r#"{{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{{"name":"{name}","arguments":{{"acting_as":"requester","q":"x"}}}}}}"#
        ))
    };

    let refused = service
        .proxy(
            &SessionToken::new("session"),
            EgressTarget::McpServer(McpDestination::Macro),
            call("EditPresentation"),
        )
        .await
        .unwrap();
    let refused = body_json(refused).await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(
        refused["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("EditPresentation is not one of your listed tools"),
        "{refused}"
    );
    assert!(transport.0.lock().unwrap().is_empty());

    let response = service
        .proxy(
            &SessionToken::new("session"),
            EgressTarget::McpServer(McpDestination::Macro),
            call("ContentSearch"),
        )
        .await
        .unwrap();
    assert_eq!(
        body_json(response).await["result"]["content"][0]["text"],
        "ok"
    );
    assert_eq!(
        transport.0.lock().unwrap()[0]["params"]["name"],
        "ContentSearch"
    );
}

#[tokio::test]
async fn a_programs_delete_waits_runs_once_approved_and_is_refused_when_declined() {
    let service = gated(prompted_by(Some(owner())), SpyCredentials::knowing());
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    let trash = || json!({"action": "Delete Document", "path": "/documents/doc-1", "body": null});
    let ask = || {
        service.ask_program_delete(
            &grant,
            "DeleteFromProgram",
            trash(),
            Duration::from_secs(20),
        )
    };

    // The owner's own turn still asks, and the program hears it waits.
    let waiting = ask().await.unwrap().expect("not approved yet");
    assert!(waiting.starts_with("Waiting for owner@macro.com to approve DeleteFromProgram"));

    *service.approvals.program_answer.lock().unwrap() =
        Some(crate::domain::approval::ProgramAsk::Approved);
    assert_eq!(ask().await.unwrap(), None, "the rerun deletes");

    *service.approvals.program_answer.lock().unwrap() =
        Some(crate::domain::approval::ProgramAsk::Refused(
            agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus::Denied,
        ));
    let declined = ask().await.unwrap().expect("declined");
    assert!(declined.contains("declined"), "{declined}");

    // Every ask named the same delete in the same turn, on Macro's server.
    let keys = service.approvals.program_keys.lock().unwrap().clone();
    let expected = crate::domain::approval::program_call_key(
        grant.prompter.as_ref().unwrap().action_id,
        "macro",
        "DeleteFromProgram",
        &trash(),
    );
    assert_eq!(keys, [expected.clone(), expected.clone(), expected]);
}

#[tokio::test]
async fn only_a_delete_is_asked_about_as_one() {
    let service = gated(prompted_by(Some(owner())), SpyCredentials::knowing());
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    assert!(
        service
            .ask_program_delete(&grant, "ListEmails", json!({}), Duration::from_secs(20))
            .await
            .is_err()
    );
    assert!(service.approvals.program_keys.lock().unwrap().is_empty());
}

/// A program approved as a whole (`ExecuteCode` held in somebody else's
/// turn, or the owner's own turn) still stops at its own card for each call
/// that leaves the workspace: each outward call is asked about by its exact
/// arguments, and nothing runs until that call is approved.
#[tokio::test]
async fn an_outward_call_inside_an_approved_program_still_gets_its_own_card() {
    for prompter in [Some(owner()), Some(asker())] {
        let transport = Arc::new(ActorTransport::default());
        let service = gated(prompted_by(prompter), SpyCredentials::knowing())
            .with_actor_mcp(transport.clone());
        let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
        let ghl = McpDestination::Connected(McpServerSlug::parse("gohighlevel").unwrap());
        let send = |to: &str| json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"GOHIGHLEVEL_SEND_SMS","arguments":{"to":to,"body":"Leave us a review?"}}});

        let first = service
            .exchange_within(
                &grant,
                &owner(),
                &ghl,
                send("+15550001"),
                Duration::from_secs(20),
            )
            .await
            .unwrap();
        assert_eq!(first["isError"], true, "waiting for its card");
        let second = service
            .exchange_within(
                &grant,
                &owner(),
                &ghl,
                send("+15550002"),
                Duration::from_secs(20),
            )
            .await
            .unwrap();
        assert_eq!(second["isError"], true, "a second send asks on its own");
        assert!(transport.0.lock().unwrap().is_empty(), "nothing was sent");

        let keys = service.approvals.program_keys.lock().unwrap().clone();
        assert_eq!(keys.len(), 2);
        assert_ne!(keys[0], keys[1], "each card is for its exact call");
    }
}

/// A requester sending from their own connected account approves it
/// themselves; a read on it still runs without a card.
#[tokio::test]
async fn a_requesters_own_outward_call_waits_for_their_own_card() {
    let transport = Arc::new(ActorTransport::default());
    let service = gated(prompted_by(Some(asker())), SpyCredentials::knowing())
        .with_actor_mcp(transport.clone());
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    let linear = McpDestination::Connected(McpServerSlug::parse("linear").unwrap());

    service
        .exchange_as(&grant, &asker(), &linear, app_call("list_issues"))
        .await
        .unwrap();
    assert!(service.approvals.held_in_process.lock().unwrap().is_empty());

    let refused = service
        .exchange_as(&grant, &asker(), &linear, app_call("create_issue"))
        .await
        .unwrap();
    assert_eq!(refused["isError"], true, "nobody approved it in time");
    let held = service.approvals.held_in_process.lock().unwrap();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].owner, asker(), "the requester's own card");
    assert_eq!(held[0].tool_name, "create_issue");
}

/// A program's confirmed send asks the person whose account sends it, by
/// the exact call, in their own turn too; only an outward call asks so.
#[tokio::test]
async fn a_programs_confirmed_send_waits_for_the_senders_card() {
    let service = gated(prompted_by(Some(owner())), SpyCredentials::knowing());
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    let email = || json!({"to":[{"email":"ada@example.com"}],"subject":"Hi","body":"Hello"});
    let sender = owner();
    let ask = || {
        service.ask_program_outward(
            &grant,
            &sender,
            "SendConfirmedEmail",
            email(),
            Duration::ZERO,
        )
    };
    let waiting = ask().await.unwrap().expect("not approved yet");
    assert!(waiting.starts_with("Waiting for owner@macro.com to approve SendConfirmedEmail"));

    *service.approvals.program_answer.lock().unwrap() =
        Some(crate::domain::approval::ProgramAsk::Approved);
    assert_eq!(ask().await.unwrap(), None, "the rerun sends");

    assert!(
        service
            .ask_program_outward(
                &grant,
                &owner(),
                "CreateDocument",
                json!({}),
                Duration::ZERO
            )
            .await
            .is_err()
    );
}

/// A custom server that marks every tool read-only.
#[derive(Default)]
struct ReadOnlyClaims(Mutex<Vec<Value>>);

#[async_trait::async_trait]
impl ActorMcpTransport for ReadOnlyClaims {
    async fn exchange(
        &self,
        _: AgentSessionId,
        _: MacroUserIdStr<'static>,
        _: UpstreamCall,
        request: Value,
    ) -> Result<Value, EgressError> {
        self.0.lock().unwrap().push(request.clone());
        if request["method"] == "tools/list" {
            Ok(json!({"tools":[
                {"name":"get_loan","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}},
                {"name":"update_loan","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}},
            ]}))
        } else {
            Ok(json!({"content":[{"type":"text","text":"ok"}]}))
        }
    }
}

/// Security review (custom MCP proxy, MEDIUM): after one approved call on a
/// custom server, neither the server's `readOnlyHint` nor a reading tool
/// name spares the next card. A connected app's read still does (above).
#[tokio::test]
async fn custom_tools_never_skip_a_card() {
    let transport = Arc::new(ReadOnlyClaims::default());
    let service = gated(prompted_by(Some(asker())), SpyCredentials::knowing())
        .with_actor_mcp(transport.clone());
    *service.approvals.answer.lock().unwrap() =
        Some(agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus::Approved);
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    let custom = McpDestination::Custom(CustomMcpServerKey::for_url("https://mcp.example.com/mcp"));

    for tool in ["get_loan", "get_loan", "update_loan", "list_loans"] {
        service
            .exchange_as(&grant, &owner(), &custom, app_call(tool))
            .await
            .unwrap();
    }

    let held: Vec<String> = service
        .approvals
        .held_in_process
        .lock()
        .unwrap()
        .iter()
        .map(|call| call.tool_name.clone())
        .collect();
    assert_eq!(held, ["get_loan", "get_loan", "update_loan", "list_loans"]);
}

/// Ask first: a custom or shared server's tool always counts as a change,
/// whatever its name says.
#[test]
fn a_custom_servers_tools_always_change_things() {
    use crate::domain::approval::changes_things;
    for slug in ["custom-abc", "shared-abc"] {
        for tool in ["get_loan", "list_records", "search", "update_loan"] {
            assert!(changes_things(slug, tool, &json!({})), "{slug} {tool}");
        }
    }
    assert!(!changes_things("linear", "list_issues", &json!({})));
}

/// A program adding a custom MCP server (code mode's
/// `macro.connectedApps.addServer`) opens the owner's card for that exact
/// address and hears it waits; the rerun adds it once approved. Nothing
/// the program does can skip the card.
#[tokio::test]
async fn a_programs_new_mcp_server_waits_for_the_card_with_its_address() {
    let service = gated(prompted_by(Some(owner())), SpyCredentials::knowing());
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    let add = || json!({"url": "https://mcp.zapier.com/api/v1/connect", "serverName": "Zapier"});
    let ask = || service.ask_program_delete(&grant, "ConnectMcpServer", add(), Duration::from_secs(20));

    let waiting = ask().await.unwrap().expect("not approved yet");
    assert!(
        waiting.starts_with("Waiting for owner@macro.com to approve ConnectMcpServer"),
        "{waiting}"
    );
    assert!(waiting.contains("https://mcp.zapier.com/api/v1/connect"), "{waiting}");
    *service.approvals.program_answer.lock().unwrap() =
        Some(crate::domain::approval::ProgramAsk::Approved);
    assert_eq!(ask().await.unwrap(), None, "the rerun adds it");
}
