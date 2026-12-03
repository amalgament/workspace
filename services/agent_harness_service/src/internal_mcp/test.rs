use super::*;
use agent_egress::domain::model::SessionToken;
use axum::http::StatusCode;

#[test]
fn task_tools_accept_only_a_task() {
    let tools = toolset();
    for name in ["link_task", "task_pull_requests"] {
        let tool = tools.tools.get(name).unwrap();
        assert_eq!(tool.input_schema["additionalProperties"], false, "{name}");
        assert_eq!(
            tool.input_schema["required"],
            serde_json::json!(["task"]),
            "{name}"
        );
    }
    assert!(
        tools.tools["task_pull_requests"]
            .annotations
            .kind
            .read_only_hint()
    );
}

#[test]
fn tool_schema_accepts_only_a_url() {
    let tools = toolset();
    let tool = tools.tools.get("set_pull_request").unwrap();
    assert_eq!(tool.input_schema["additionalProperties"], false);
    assert_eq!(tool.input_schema["required"], serde_json::json!(["url"]));
    assert_eq!(
        tool.input_schema["properties"].as_object().unwrap().len(),
        1
    );
}

use agent_session::{
    domain::{
        model::{AgentSessionId, SessionStatus},
        ports::{AgentSessionLogRepo, AgentSessionRepo},
        pull_request::SessionPullRequestService,
        session_task::{
            LinkedTask, PullRequestState, SessionTaskError, SessionTasks, TaskPullRequest,
            TaskPullRequests,
        },
    },
    testing::{InMemoryAgentSessionRepo, RecordingRealtime, test_agent_session},
};
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use tower::ServiceExt;

type BoxFuture<'a, T> = std::pin::Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Answers task tools with fixed values and records which session linked what.
#[derive(Clone, Default)]
struct FixedTasks {
    linked: Arc<std::sync::Mutex<Vec<(AgentSessionId, String)>>>,
}

impl SessionTasks for FixedTasks {
    fn link_task<'a>(
        &'a self,
        session: AgentSessionId,
        _owner: &'a macro_user_id::user_id::MacroUserIdStr<'static>,
        task: &'a str,
    ) -> BoxFuture<'a, Result<LinkedTask, SessionTaskError>> {
        self.linked.lock().unwrap().push((session, task.to_owned()));
        Box::pin(async move {
            Ok(LinkedTask {
                task_id: task.to_owned(),
                title: "Fix the thing".into(),
                url: format!("https://macro.com/app/task/{task}"),
                reference: "ENG-42".into(),
                mention: format!(
                    r#"<m-document-mention>{{"documentId":"{task}","blockName":"task","documentName":"Fix the thing","blockParams":{{}},"collapsed":false}}</m-document-mention>"#
                ),
                pull_request: None,
            })
        })
    }

    fn task_pull_requests<'a>(
        &'a self,
        _owner: &'a macro_user_id::user_id::MacroUserIdStr<'static>,
        task: &'a str,
    ) -> BoxFuture<'a, Result<TaskPullRequests, SessionTaskError>> {
        Box::pin(async move {
            Ok(TaskPullRequests {
                task_id: task.to_owned(),
                pull_requests: vec![TaskPullRequest {
                    url: "https://github.com/org/repo/pull/1".into(),
                    title: Some("Fix the thing".into()),
                    state: Some(PullRequestState::Open),
                }],
            })
        })
    }

    fn link_session_pull_request<'a>(
        &'a self,
        _session: AgentSessionId,
        _owner: &'a macro_user_id::user_id::MacroUserIdStr<'static>,
    ) -> BoxFuture<'a, Result<(), SessionTaskError>> {
        Box::pin(async { Ok(()) })
    }
}

async fn rpc(
    app: Router,
    token: Option<&str>,
    method: &str,
    params: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    rpc_host(app, token, method, params, "localhost").await
}

async fn rpc_host(
    app: Router,
    token: Option<&str>,
    method: &str,
    mut params: serde_json::Value,
    host: &str,
) -> (StatusCode, serde_json::Value) {
    if method == "tools/call"
        && !matches!(
            params["name"].as_str(),
            Some("DescribeCodeTools" | "ReadCodeDocs")
        )
    {
        params["arguments"]["acting_as"] = serde_json::json!("owner");
    }
    let mut request = Request::builder()
        .method("POST")
        .uri("/mcp/internal")
        .header("host", host)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream");
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let response = app
        .oneshot(
            request
                .body(Body::from(
                    serde_json::json!({
                        "jsonrpc": "2.0", "id": 1, "method": method, "params": params,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

#[tokio::test]
async fn each_harness_gets_only_internal_tools_and_writes_only_its_session() {
    for harness in ["cursor", "claude-code", "macrod"] {
        let repo = InMemoryAgentSessionRepo::new();
        let mut session = test_agent_session(AgentSessionId::new());
        session.harness = harness.into();
        session.repo_url = Some("git@github.com:org/repo.git".into());
        repo.insert_session(session.clone());
        let other = test_agent_session(AgentSessionId::new());
        repo.insert_session(other.clone());
        repo.set_egress_token_hash(session.id, &SessionToken::new("secret").hash())
            .await
            .unwrap();
        let tasks = FixedTasks::default();
        let app = router(
            Arc::new(repo.clone()),
            configured_hosts(&[
                "http://agent-harness-service:8102",
                "http://localhost:31327",
                "http://10.210.0.1:31327",
            ])
            .unwrap(),
            InternalTools {
                service: Arc::new(SessionPullRequestService::new(
                    repo.clone(),
                    RecordingRealtime::new(),
                    Arc::new(tasks.clone()),
                )),
                tasks: Arc::new(tasks.clone()),
                code_mode: None,
                cognition: None,
                reviews: Arc::new(OnceLock::new()),
                gate: Arc::new(agent_inmem::domain::tool_gate::UngatedNativeTools),
                app_url: "https://macro.com".into(),
                drafts: None,
            },
        );
        for (host, expected) in [
            ("10.210.0.1:31327", StatusCode::OK),
            ("unconfigured.test", StatusCode::FORBIDDEN),
        ] {
            assert_eq!(rpc_host(app.clone(), Some("secret"), "initialize", serde_json::json!({
                "protocolVersion":"2025-03-26", "capabilities":{}, "clientInfo":{"name":"test","version":"1"}
            }), host).await.0, expected);
        }
        assert_eq!(
            rpc(app.clone(), None, "tools/list", serde_json::json!({}))
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            rpc(
                app.clone(),
                Some("wrong"),
                "tools/list",
                serde_json::json!({})
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );
        let (status, initialized) = rpc(
            app.clone(),
            Some("secret"),
            "initialize",
            serde_json::json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "1.0.0" },
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{initialized}");
        let instructions = initialized["result"]["instructions"].as_str().unwrap();
        assert!(instructions.contains("macro_internal.set_pull_request"));
        assert!(instructions.contains("register its URL"));
        assert!(instructions.contains(prompt::pull_requests::READY_PULL_REQUEST));
        assert!(instructions.contains("submit it with macro_internal.DecideReview"));
        assert!(instructions.contains("Should I kick it off?"));
        let (status, listed) = rpc(
            app.clone(),
            Some("secret"),
            "tools/list",
            serde_json::json!({}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let mut names: Vec<&str> = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "DecideReview",
                "GetReview",
                "PresentReview",
                "ReadViewFormat",
                "ShowView",
                "link_task",
                "set_pull_request",
                "task_pull_requests"
            ]
        );
        let description = |name: &str| {
            listed["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|tool| tool["name"] == name)
                .and_then(|tool| tool["description"].as_str())
                .unwrap()
                .to_owned()
        };
        assert!(description("PresentReview").contains("Should I kick it off?"));
        assert!(description("DecideReview").contains("Should I kick it off?"));
        assert!(description("DecideReview").contains("not ready yet"));
        let read_review = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "GetReview")
            .unwrap();
        assert_eq!(read_review["annotations"]["readOnlyHint"], true);
        let schema = |name: &str| {
            listed["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|tool| tool["name"] == name)
                .map(|tool| tool["inputSchema"].clone())
                .unwrap()
        };
        // ShowView presents for a person, so it takes the actor choice;
        // reading the view format uses nobody's access.
        assert!(
            schema("ShowView")["required"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("acting_as"))
        );
        assert!(schema("ReadViewFormat")["properties"]["acting_as"].is_null());
        // The presentation tool is advertised without code mode, but startup
        // wiring must be complete before a call can create a saved review.
        let (_, unavailable) = rpc(
            app.clone(),
            Some("secret"),
            "tools/call",
            serde_json::json!({
                "name": "PresentReview", "arguments": {
                    "kind": "email", "title": "Draft", "drafts": [{"subject":"Review", "body":"Draft body", "to":[{"email":"preview@example.test"}]}]
                },
            }),
        )
        .await;
        assert_eq!(
            unavailable["error"]["message"],
            "Review service is unavailable"
        );
        let (_, linked) = rpc(
            app.clone(),
            Some("secret"),
            "tools/call",
            serde_json::json!({
                "name": "link_task", "arguments": {"task": "MACRO-abc"},
            }),
        )
        .await;
        assert_ne!(linked["result"]["isError"], true, "{linked}");
        let linked: serde_json::Value =
            serde_json::from_str(linked["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            linked,
            serde_json::json!({
                "task_id": "MACRO-abc",
                "title": "Fix the thing",
                "url": "https://macro.com/app/task/MACRO-abc",
                "reference": "ENG-42",
                "mention": "<m-document-mention>{\"documentId\":\"MACRO-abc\",\"blockName\":\"task\",\"documentName\":\"Fix the thing\",\"blockParams\":{},\"collapsed\":false}</m-document-mention>",
                "pull_request": null,
            })
        );
        assert_eq!(
            *tasks.linked.lock().unwrap(),
            [(session.id, "MACRO-abc".to_owned())]
        );
        let (_, pull_requests) = rpc(
            app.clone(),
            Some("secret"),
            "tools/call",
            serde_json::json!({
                "name": "task_pull_requests", "arguments": {"task": "MACRO-abc"},
            }),
        )
        .await;
        let pull_requests: serde_json::Value = serde_json::from_str(
            pull_requests["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            pull_requests,
            serde_json::json!({
                "task_id": "MACRO-abc",
                "pull_requests": [{
                    "url": "https://github.com/org/repo/pull/1",
                    "title": "Fix the thing",
                    "state": "open",
                }],
            })
        );
        let (_, bad) = rpc(app.clone(), Some("secret"), "tools/call", serde_json::json!({
            "name": "set_pull_request", "arguments": {"url": "https://github.com/org/repo/pull/1", "session": other.id.as_uuid()},
        })).await;
        assert!(bad.get("error").is_some(), "{bad}");
        let (_, called) = rpc(app.clone(), Some("secret"), "tools/call", serde_json::json!({
            "name": "set_pull_request", "arguments": {"url": "https://github.com/org/repo/pull/1"},
        })).await;
        assert!(called.get("error").is_none(), "{called}");
        assert_ne!(called["result"]["isError"], true, "{called}");
        let output: serde_json::Value =
            serde_json::from_str(called["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            output,
            serde_json::json!({
                "pull_request_url": "https://github.com/org/repo/pull/1",
                "session_url": format!("https://macro.com/app/agent/{}", session.id),
            })
        );
        assert_eq!(
            repo.get(session.id)
                .await
                .unwrap()
                .pull_request_url
                .as_deref(),
            Some("https://github.com/org/repo/pull/1")
        );
        assert_eq!(repo.get(other.id).await.unwrap().pull_request_url, None);
        assert!(repo.list_by_session(session.id).await.unwrap().is_empty());
        assert!(repo.list_by_session(other.id).await.unwrap().is_empty());
        repo.set_egress_token_hash(session.id, &SessionToken::new("rotated").hash())
            .await
            .unwrap();
        assert_eq!(
            rpc(
                app.clone(),
                Some("secret"),
                "tools/list",
                serde_json::json!({})
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );
        session.status = SessionStatus::Disconnected;
        repo.insert_session(session);
        assert_eq!(
            rpc(app, Some("rotated"), "tools/list", serde_json::json!({}))
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
    }
}

mod code_mode;

#[test]
fn code_results_send_pixels_as_images_and_keep_the_receipt_structured() {
    let receipt = serde_json::json!({
        "executionId": "e",
        "status": "succeeded",
        "result": {"data": 1, "reviews": [], "images": [{"id": "render-1"}]},
        "modelMedia": [{"type": "image", "mediaType": "image/png", "data": "iVBORw0KGgo="}],
    });
    let result = code_result(receipt.clone());
    assert_eq!(result.structured_content, Some(receipt));
    let text = result.content[0].as_text().unwrap();
    assert!(!text.text.contains("iVBORw0KGgo"), "{}", text.text);
    let image = result.content[1].as_image().unwrap();
    assert_eq!(
        (image.data.as_str(), image.mime_type.as_str()),
        ("iVBORw0KGgo=", "image/png")
    );
    assert_eq!(result.content.len(), 2);
}

/// A runtime calling this server (an opencode runner, the coder) runs its
/// tools in its session, as the in-process agent does: the outside-action
/// meter reads that session's record (who prompted the turn, the run), never
/// treating the call as unattended background work.
#[test]
fn session_tool_requests_name_their_session_for_the_meter() {
    let session = test_agent_session(AgentSessionId::new());
    let user = macro_user_id::user_id::MacroUserIdStr::try_from_email("owner@example.invalid")
        .expect("a user id");
    let request = session_request(user.clone(), &session);
    let id = session.id.to_string();
    assert_eq!(
        request.outside_origin(),
        ai_toolset::outside::CallOrigin::Session(&id)
    );
    assert_eq!(request.user_id, user);
}

/// An opencode chat runner asks for direct tools: code mode is neither
/// listed nor run for it, whatever the deployment offers.
#[tokio::test]
async fn a_direct_client_is_never_given_code_mode() {
    let repo = InMemoryAgentSessionRepo::new();
    let session = test_agent_session(AgentSessionId::new());
    repo.insert_session(session.clone());
    repo.set_egress_token_hash(session.id, &SessionToken::new("secret").hash())
        .await
        .unwrap();
    let tasks = FixedTasks::default();
    let app = router(
        Arc::new(repo.clone()),
        configured_hosts(&["http://localhost:31327"]).unwrap(),
        InternalTools {
            service: Arc::new(SessionPullRequestService::new(
                repo.clone(),
                RecordingRealtime::new(),
                Arc::new(tasks.clone()),
            )),
            tasks: Arc::new(tasks.clone()),
            code_mode: None,
            cognition: None,
            reviews: Arc::new(OnceLock::new()),
            gate: Arc::new(agent_inmem::domain::tool_gate::UngatedNativeTools),
            app_url: "https://macro.com".into(),
            drafts: None,
        },
    );
    let request = Request::builder()
        .method("POST")
        .uri("/mcp/internal")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("authorization", "Bearer secret")
        .header(
            agent_egress::domain::sandbox_tools::COMPACT_CATALOG_HEADER,
            agent_egress::domain::sandbox_tools::COMPACT_CATALOG_DIRECT,
        )
        .body(Body::from(
            serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "ExecuteCode", "arguments": {"code": "1"}},
            })
            .to_string(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["result"]["isError"], true, "{body}");
    assert!(
        body["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("not available here"),
        "{body}"
    );
    assert!(
        !listed_tools(false)
            .iter()
            .any(|tool| tool.name == "ExecuteCode")
    );
}

/// Records each hand-back and answers it as the scheduler would.
#[derive(Default)]
struct RecordedSubmissions(std::sync::Mutex<Vec<(String, uuid::Uuid, String)>>);

#[async_trait::async_trait]
impl routine_drafts::DraftSubmissions for RecordedSubmissions {
    async fn submit(
        &self,
        owner: &macro_user_id::user_id::MacroUserIdStr<'static>,
        session: uuid::Uuid,
        routine: scheduled_action::domain::models::ActionConfiguration,
        _created: Vec<scheduled_action::domain::models::CreatedItem>,
    ) -> anyhow::Result<scheduled_action::domain::models::RoutineCheck> {
        self.0
            .lock()
            .unwrap()
            .push((owner.to_string(), session, routine.name.clone()));
        Ok(scheduled_action::domain::models::RoutineCheck {
            ok: true,
            problems: Vec::new(),
            steps: Vec::new(),
            routine,
        })
    }
}

/// A hidden background session its opener briefed: a routine draft.
fn drafting_session() -> agent_session::domain::model::AgentSession {
    let mut session = test_agent_session(AgentSessionId::new());
    session.visibility = agent_session::domain::model::SessionVisibility::Hidden;
    session.origin = trigger_context::TriggerOrigin::Requested {
        by: session.owner_id.as_user().unwrap().clone(),
    };
    session.instructions = Some("Draft routines.".into());
    session
}

fn submit_arguments() -> serde_json::Value {
    serde_json::json!({
        "routine": {
            "name": "Bug tasks",
            "trigger": { "type": "cron", "schedule": "0 0 9 * * MON", "timezone": "UTC" },
            "steps": [{ "type": "agent", "model": "auto", "instructions": "Summarize." }],
        },
    })
}

/// A routine draft's session is listed SubmitRoutineDraft and hands back
/// its own draft as its owner; no argument can name another session, and a
/// session that drafts nothing is neither listed it nor heard.
#[tokio::test]
async fn only_a_drafting_session_hands_back_and_only_its_own_draft() {
    let repo = InMemoryAgentSessionRepo::new();
    let drafting = drafting_session();
    let chatting = test_agent_session(AgentSessionId::new());
    for (session, token) in [(&drafting, "drafting"), (&chatting, "chatting")] {
        repo.insert_session(session.clone());
        repo.set_egress_token_hash(session.id, &SessionToken::new(token).hash())
            .await
            .unwrap();
    }
    let submissions = Arc::new(RecordedSubmissions::default());
    let tasks = FixedTasks::default();
    let app = router(
        Arc::new(repo.clone()),
        configured_hosts(&["http://localhost:31327"]).unwrap(),
        InternalTools {
            service: Arc::new(SessionPullRequestService::new(
                repo.clone(),
                RecordingRealtime::new(),
                Arc::new(tasks.clone()),
            )),
            tasks: Arc::new(tasks.clone()),
            code_mode: None,
            cognition: None,
            reviews: Arc::new(OnceLock::new()),
            gate: Arc::new(agent_inmem::domain::tool_gate::UngatedNativeTools),
            app_url: "https://macro.com".into(),
            drafts: Some(submissions.clone()),
        },
    );
    let listed = |token: &'static str| {
        let app = app.clone();
        async move {
            let (_, listed) = rpc(app, Some(token), "tools/list", serde_json::json!({})).await;
            listed["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|tool| tool["name"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        }
    };
    assert!(
        listed("drafting")
            .await
            .contains(&"SubmitRoutineDraft".to_owned())
    );
    assert!(
        !listed("chatting")
            .await
            .contains(&"SubmitRoutineDraft".to_owned())
    );

    // The chat session is refused, and nothing reaches the scheduler.
    let (_, refused) = rpc(
        app.clone(),
        Some("chatting"),
        "tools/call",
        serde_json::json!({ "name": "SubmitRoutineDraft", "arguments": submit_arguments() }),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(submissions.0.lock().unwrap().is_empty());

    // An argument naming a session is no part of the tool.
    let mut naming = submit_arguments();
    naming["session"] = serde_json::json!(chatting.id.to_string());
    let (_, named) = rpc(
        app.clone(),
        Some("drafting"),
        "tools/call",
        serde_json::json!({ "name": "SubmitRoutineDraft", "arguments": naming }),
    )
    .await;
    assert!(
        named["error"].is_object() || named["result"]["isError"] == true,
        "{named}"
    );
    assert!(submissions.0.lock().unwrap().is_empty());

    let (_, submitted) = rpc(
        app.clone(),
        Some("drafting"),
        "tools/call",
        serde_json::json!({ "name": "SubmitRoutineDraft", "arguments": submit_arguments() }),
    )
    .await;
    assert_ne!(submitted["result"]["isError"], true, "{submitted}");
    let verdict: serde_json::Value =
        serde_json::from_str(submitted["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        verdict,
        serde_json::json!({ "ok": true, "problems": [], "steps": [] })
    );
    assert_eq!(
        *submissions.0.lock().unwrap(),
        [(
            drafting.owner_id.as_user().unwrap().to_string(),
            drafting.id.as_uuid(),
            "Bug tasks".to_owned()
        )]
    );
}

/// The sandboxed coder sends no header: its token, minted for a managed
/// sandbox, is what keeps code mode from it. Any other token is unchanged.
#[tokio::test]
async fn a_managed_sandbox_is_never_given_code_mode() {
    use agent_egress::domain::model::SessionOrigin;
    let sandbox = SessionToken::mint_for(SessionOrigin::ManagedSandbox);
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        axum::http::header::AUTHORIZATION,
        format!("Bearer {}", sandbox.as_str()).parse().unwrap(),
    );
    assert!(is_managed_sandbox(&headers));
    headers.insert(
        axum::http::header::AUTHORIZATION,
        format!("Bearer {}", SessionToken::mint().as_str())
            .parse()
            .unwrap(),
    );
    assert!(!is_managed_sandbox(&headers));

    let repo = InMemoryAgentSessionRepo::new();
    let session = test_agent_session(AgentSessionId::new());
    repo.insert_session(session.clone());
    repo.set_egress_token_hash(session.id, &sandbox.hash())
        .await
        .unwrap();
    let tasks = FixedTasks::default();
    let app = router(
        Arc::new(repo.clone()),
        configured_hosts(&["http://localhost:31327"]).unwrap(),
        InternalTools {
            service: Arc::new(SessionPullRequestService::new(
                repo.clone(),
                RecordingRealtime::new(),
                Arc::new(tasks.clone()),
            )),
            tasks: Arc::new(tasks.clone()),
            code_mode: None,
            cognition: None,
            reviews: Arc::new(OnceLock::new()),
            gate: Arc::new(agent_inmem::domain::tool_gate::UngatedNativeTools),
            app_url: "https://macro.com".into(),
            drafts: None,
        },
    );
    let (status, body) = rpc(
        app,
        Some(sandbox.as_str()),
        "tools/call",
        serde_json::json!({"name": "ExecuteCode", "arguments": {"code": "1"}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["isError"], true, "{body}");
    assert!(
        body["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("not available here"),
        "{body}"
    );
}
