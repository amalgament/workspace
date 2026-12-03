use super::*;
use ai_toolset::AsyncToolCollection;
use bot_id::BotId;
use rmcp::{handler::server::ServerHandler, model::ErrorCode};

fn empty_service() -> AuthenticatedToolService<()> {
    AuthenticatedToolService::new(
        Arc::new(AsyncToolCollection::new()),
        (),
        "https://macro.com".to_owned(),
        url::Url::parse("https://static-file-service.macro.com").unwrap(),
        McpAnalytics::disabled(),
    )
}

#[tokio::test]
async fn server_info_advertises_the_brand() {
    let info = empty_service().get_info();

    assert_eq!(info.server_info.name, "amalgament-tools");
    assert_eq!(info.server_info.title.as_deref(), Some("Amalgament"));
    assert_eq!(info.server_info.version, env!("CARGO_PKG_VERSION"));
    assert!(
        info.server_info
            .description
            .as_deref()
            .is_some_and(|description| description.contains("documents, emails, and messages"))
    );
    assert!(info.capabilities.tools.is_some());
}

#[tokio::test]
async fn server_info_advertises_the_brand_icon() {
    let info = empty_service().get_info();

    let icons = info
        .server_info
        .icons
        .expect("server should advertise an icon");
    let [icon] = icons.as_slice() else {
        panic!("server should advertise exactly one icon");
    };

    // The brand's square icon from the web app's public assets.
    assert_eq!(icon.src, "https://macro.com/app/favicon.png");
    assert_eq!(icon.mime_type.as_deref(), Some("image/png"));
    assert_eq!(
        icon.sizes.as_deref(),
        Some(["512x512".to_owned()].as_slice())
    );
}

#[tokio::test]
async fn server_instructions_describe_available_workflows() {
    let instructions = empty_service()
        .get_info()
        .instructions
        .expect("server should provide MCP instructions");

    for expected_text in [
        "Amalgament workspace",
        "ContentSearch",
        "NameSearch",
        "ReadContent",
        "ReadMetadata",
        "ReadAgentSession",
        "ReadChannelMessages",
        "ReadChannelThread",
        "ReadChannelMessageContext",
        "downloadable URLs",
        "CreateDocument",
        "QueryDatabase with CREATE DATABASE",
        "ListEntities",
        "ListSkills",
        "ReadSkill",
    ] {
        assert!(
            instructions.contains(expected_text),
            "instructions should mention {expected_text}"
        );
    }
}

#[tokio::test]
async fn server_instructions_link_items_as_urls_not_mention_tags() {
    let instructions = empty_service()
        .get_info()
        .instructions
        .expect("server should provide MCP instructions");

    // MCP responses must link items with plain URLs built from the app base URL.
    assert!(
        instructions.contains("https://macro.com/app/"),
        "instructions should build item links from the app base url"
    );
    // And must steer the model away from the in-app mention markup.
    assert!(
        instructions.contains("<m-document-mention>"),
        "instructions should reference the mention tag it is forbidding"
    );
    assert!(
        instructions.contains("Do NOT emit"),
        "instructions should forbid emitting mention tags in MCP responses"
    );
    // Lists of items should be rendered as a table with number/name/link columns.
    for column in ["number", "name", "link"] {
        assert!(
            instructions.contains(column),
            "instructions should describe the {column} table column"
        );
    }
}

#[tokio::test]
async fn empty_toolset_lists_no_tools() {
    assert!(empty_service().tool_definitions().is_empty());
}

/// Anthropic's connector directory rejects any tool missing a display title or
/// the applicable `readOnlyHint`/`destructiveHint`, and any tool name over 64
/// characters. Assert it against the toolset the server actually exposes, so a
/// newly added tool can't quietly regress the submission.
#[test]
fn tools_hidden_from_chatgpt_still_exist() {
    let tools = ai_tools::tools_for(ai_tools::AiHost::Mcp);
    for name in HIDDEN_FROM_CHATGPT {
        assert!(tools.toolset.tools.contains_key(name), "{name} was renamed");
    }
}

#[test]
fn every_exposed_tool_meets_directory_requirements() {
    let tools = ai_tools::tools_for(ai_tools::AiHost::Mcp);
    assert!(
        !tools.toolset.tools.is_empty(),
        "the MCP toolset should not be empty"
    );

    for (name, tool) in tools.toolset.tools.iter() {
        let annotations = mcp_annotations(&tool.annotations);

        assert!(
            name.len() <= 64,
            "{name} exceeds the 64-character tool name limit"
        );
        assert!(
            annotations
                .title
                .as_deref()
                .is_some_and(|title| !title.trim().is_empty()),
            "{name} has no display title"
        );
        assert!(
            annotations.read_only_hint.is_some(),
            "{name} has no readOnlyHint"
        );
        assert!(
            annotations.destructive_hint.is_some(),
            "{name} has no destructiveHint"
        );
        assert!(
            !(annotations.read_only_hint == Some(true)
                && annotations.destructive_hint == Some(true)),
            "{name} claims to be both read-only and destructive"
        );
    }
}

#[test]
fn read_only_tools_map_to_read_only_hint() {
    let annotations = mcp_annotations(&ai_toolset::ToolAnnotations::read_only("Read document"));

    assert_eq!(annotations.title.as_deref(), Some("Read document"));
    assert_eq!(annotations.read_only_hint, Some(true));
    assert_eq!(annotations.destructive_hint, Some(false));
    assert_eq!(annotations.idempotent_hint, Some(true));
    assert_eq!(annotations.open_world_hint, Some(false));
}

#[test]
fn destructive_tools_map_to_destructive_hint() {
    let annotations =
        mcp_annotations(&ai_toolset::ToolAnnotations::destructive("Send email").with_open_world());

    assert_eq!(annotations.title.as_deref(), Some("Send email"));
    assert_eq!(annotations.read_only_hint, Some(false));
    assert_eq!(annotations.destructive_hint, Some(true));
    assert_eq!(annotations.open_world_hint, Some(true));
}

#[test]
fn additive_tools_set_neither_hint() {
    let annotations = mcp_annotations(&ai_toolset::ToolAnnotations::additive("Create document"));

    assert_eq!(annotations.read_only_hint, Some(false));
    assert_eq!(annotations.destructive_hint, Some(false));
}

#[test]
fn authenticated_user_id_is_read_from_http_request_parts() {
    let expected_user_id = MacroUserIdStr::try_from_email("User@macro.com").unwrap();
    let mut parts = http::Request::new(()).into_parts().0;
    parts.extensions.insert(expected_user_id.clone());

    let mut extensions = rmcp::model::Extensions::new();
    extensions.insert(parts);

    let user_id = AuthenticatedToolService::<()>::authenticated_user_id(&extensions).unwrap();

    assert_eq!(user_id, expected_user_id);
}

#[test]
fn authenticated_user_id_requires_request_parts() {
    let error =
        AuthenticatedToolService::<()>::authenticated_user_id(&rmcp::model::Extensions::new())
            .expect_err("missing request parts should fail auth extraction");

    assert_eq!(error.code, ErrorCode::INTERNAL_ERROR);
    assert_eq!(error.message, "missing user identity — is auth configured?");
}

#[test]
fn authenticated_user_id_requires_user_extension_inside_request_parts() {
    let parts = http::Request::new(()).into_parts().0;
    let mut extensions = rmcp::model::Extensions::new();
    extensions.insert(parts);

    let error = AuthenticatedToolService::<()>::authenticated_user_id(&extensions)
        .expect_err("missing user id should fail auth extraction");

    assert_eq!(error.code, ErrorCode::INTERNAL_ERROR);
    assert_eq!(error.message, "missing user identity — is auth configured?");
}

fn call_extensions(
    caller: Option<ToolCaller>,
    headers: &[(&str, &str)],
) -> rmcp::model::Extensions {
    let mut request = http::Request::new(());
    for (name, value) in headers {
        request.headers_mut().insert(
            http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
            http::HeaderValue::from_str(value).unwrap(),
        );
    }
    let mut parts = request.into_parts().0;
    if let Some(caller) = caller {
        parts.extensions.insert(caller);
    }
    let mut extensions = rmcp::model::Extensions::new();
    extensions.insert(parts);
    extensions
}

/// The caller is whatever the bearer middleware authenticated; a bot the
/// request names for itself never replaces it.
#[test]
fn the_caller_is_the_authenticated_one_not_one_the_request_names() {
    let forged = BotId::TEST_A.to_string();

    assert_eq!(
        caller(&call_extensions(
            Some(ToolCaller::ApiKey),
            &[("x-macro-agent-id", &forged), ("x-macro-bot-id", &forged)],
        ))
        .unwrap(),
        ToolCaller::ApiKey
    );
}

/// With no authenticated caller there is nothing to write as, so the call
/// fails instead of falling back to the Macro bot.
#[test]
fn a_call_without_a_caller_is_refused() {
    let error = caller(&call_extensions(None, &[])).expect_err("no caller");

    assert_eq!(error.code, ErrorCode::INTERNAL_ERROR);
}

mod code_mode {
    use super::*;
    use agent_code_mode::domain::{
        CodeModeError, ExecutionStatus, UserCodeMode, UserExecutionReceipt,
    };
    use ai_toolset::{ToolAnnotated, ToolAnnotations};
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use code_execution::domain::ExecuteRequest;
    use rmcp::transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    };
    use serde::Deserialize;
    use std::sync::Mutex;
    use tokio_util::sync::CancellationToken;
    use tower::ServiceExt;

    const USER: &str = "user@example.com";

    /// Records who ran what, as which agent, and returns the source length as data.
    #[derive(Default)]
    struct Runs(
        Mutex<Vec<(String, String)>>,
        Mutex<Vec<ToolCaller>>,
        Mutex<Vec<Option<uuid::Uuid>>>,
    );
    #[async_trait::async_trait]
    impl UserCodeMode for Runs {
        async fn execute(
            &self,
            user: &MacroUserIdStr<'static>,
            caller: &ToolCaller,
            session: Option<uuid::Uuid>,
            request: ExecuteRequest,
            _: CancellationToken,
        ) -> Result<UserExecutionReceipt, CodeModeError> {
            self.1.lock().unwrap().push(caller.clone());
            self.2.lock().unwrap().push(session);
            self.0
                .lock()
                .unwrap()
                .push((user.to_string(), request.source.clone()));
            Ok(UserExecutionReceipt {
                status: ExecutionStatus::Succeeded,
                activity: vec![],
                activity_truncated: false,
                result: Some(serde_json::json!({"data": request.source.len()})),
                error: None,
            })
        }
    }

    /// Direct tools that used to leak next to code mode on `tools/list`.
    #[derive(Deserialize, schemars::JsonSchema)]
    #[schemars(title = "NameSearch", description = "Search by name.")]
    struct NameSearch {}
    impl ToolAnnotated for NameSearch {
        const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Search by name");
    }
    #[async_trait::async_trait]
    impl ai_toolset::AsyncTool<()> for NameSearch {
        type Output = serde_json::Value;
        async fn call(
            &self,
            _: ai_toolset::ServiceContext<()>,
            _: ai_toolset::RequestContext,
        ) -> ai_toolset::ToolResult<Self::Output> {
            Ok(serde_json::json!({"ok": true}))
        }
    }

    #[derive(Deserialize, schemars::JsonSchema)]
    #[schemars(title = "ReadContent", description = "Read a document.")]
    struct ReadContent {}
    impl ToolAnnotated for ReadContent {
        const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Read document");
    }
    #[async_trait::async_trait]
    impl ai_toolset::AsyncTool<()> for ReadContent {
        type Output = serde_json::Value;
        async fn call(
            &self,
            _: ai_toolset::ServiceContext<()>,
            _: ai_toolset::RequestContext,
        ) -> ai_toolset::ToolResult<Self::Output> {
            Ok(serde_json::json!({"ok": true}))
        }
    }

    #[derive(Deserialize, schemars::JsonSchema)]
    #[schemars(title = "EditDocument", description = "Edit a document.")]
    struct EditDocument {}
    impl ToolAnnotated for EditDocument {
        const ANNOTATIONS: ToolAnnotations = ToolAnnotations::destructive("Edit document");
    }
    #[async_trait::async_trait]
    impl ai_toolset::AsyncTool<()> for EditDocument {
        type Output = serde_json::Value;
        async fn call(
            &self,
            _: ai_toolset::ServiceContext<()>,
            _: ai_toolset::RequestContext,
        ) -> ai_toolset::ToolResult<Self::Output> {
            Ok(serde_json::json!({"ok": true}))
        }
    }

    #[derive(Deserialize, schemars::JsonSchema)]
    #[schemars(title = "ListCalendarEvents", description = "List calendar events.")]
    struct ListCalendarEvents {}
    impl ToolAnnotated for ListCalendarEvents {
        const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("List calendar events");
    }
    /// A list, as ListCodeProjects, ListFiles and ProjectHistory answer.
    #[async_trait::async_trait]
    impl ai_toolset::AsyncTool<()> for ListCalendarEvents {
        type Output = serde_json::Value;
        async fn call(
            &self,
            _: ai_toolset::ServiceContext<()>,
            _: ai_toolset::RequestContext,
        ) -> ai_toolset::ToolResult<Self::Output> {
            Ok(serde_json::json!([{"id": "e1"}, {"id": "e2"}]))
        }
    }

    #[derive(Deserialize, schemars::JsonSchema)]
    #[schemars(title = "ManageAgentSession", description = "Manage a session.")]
    struct ManageAgentSession {}
    impl ToolAnnotated for ManageAgentSession {
        const ANNOTATIONS: ToolAnnotations = ToolAnnotations::destructive("Manage a session");
    }
    #[async_trait::async_trait]
    impl ai_toolset::AsyncTool<()> for ManageAgentSession {
        type Output = serde_json::Value;
        async fn call(
            &self,
            _: ai_toolset::ServiceContext<()>,
            _: ai_toolset::RequestContext,
        ) -> ai_toolset::ToolResult<Self::Output> {
            Ok(serde_json::json!({"ok": true}))
        }
    }

    /// A generic code executor, which ChatGPT is never offered.
    #[derive(Deserialize, schemars::JsonSchema)]
    #[schemars(title = "BashCodeExecution", description = "Run a shell command.")]
    struct BashCodeExecution {}
    impl ToolAnnotated for BashCodeExecution {
        const ANNOTATIONS: ToolAnnotations =
            ToolAnnotations::destructive("Run a shell command").with_open_world();
    }
    #[async_trait::async_trait]
    impl ai_toolset::AsyncTool<()> for BashCodeExecution {
        type Output = serde_json::Value;
        async fn call(
            &self,
            _: ai_toolset::ServiceContext<()>,
            _: ai_toolset::RequestContext,
        ) -> ai_toolset::ToolResult<Self::Output> {
            Ok(serde_json::json!({"ran": true}))
        }
    }

    const DIRECT_TOOLS: [&str; 6] = [
        "BashCodeExecution",
        "EditDocument",
        "ListCalendarEvents",
        "ManageAgentSession",
        "NameSearch",
        "ReadContent",
    ];
    /// Everything but the code executor: ChatGPT drives agent sessions too
    /// (owner decision 2026-11-19).
    const CHATGPT_TOOLS: [&str; 5] = [
        "EditDocument",
        "ListCalendarEvents",
        "ManageAgentSession",
        "NameSearch",
        "ReadContent",
    ];

    fn catalog() -> Arc<AsyncToolCollection<()>> {
        Arc::new(
            AsyncToolCollection::new()
                .add_tool::<NameSearch, ()>()
                .add_tool::<ReadContent, ()>()
                .add_tool::<EditDocument, ()>()
                .add_tool::<ListCalendarEvents, ()>()
                .add_tool::<ManageAgentSession, ()>()
                .add_tool::<BashCodeExecution, ()>(),
        )
    }

    fn catalog_service() -> AuthenticatedToolService<()> {
        catalog_service_with(catalog())
    }

    fn catalog_service_with(catalog: Arc<AsyncToolCollection<()>>) -> AuthenticatedToolService<()> {
        AuthenticatedToolService::new(
            catalog,
            (),
            "https://macro.com".to_owned(),
            url::Url::parse("https://static-file-service.macro.com").unwrap(),
            McpAnalytics::disabled(),
        )
    }

    fn app(runs: Arc<dyn UserCodeMode>) -> axum::Router {
        app_offering(Some(crate::public_mcp::PublicCodeMode { service: runs }))
    }

    /// The server as `public_mcp::router` builds it for the code mode a
    /// deployment offers, if any.
    fn app_offering(code_mode: Option<crate::public_mcp::PublicCodeMode>) -> axum::Router {
        app_offering_with(catalog, code_mode)
    }

    /// [`app_offering`] over another catalog.
    fn app_offering_with(
        catalog: fn() -> Arc<AsyncToolCollection<()>>,
        code_mode: Option<crate::public_mcp::PublicCodeMode>,
    ) -> axum::Router {
        app_holding(catalog, code_mode, None)
    }

    /// [`app_offering_with`], holding calls that need the person's approval
    /// with `held`.
    fn app_holding(
        catalog: fn() -> Arc<AsyncToolCollection<()>>,
        code_mode: Option<crate::public_mcp::PublicCodeMode>,
        held: Option<Arc<dyn crate::public_mcp::held_deletes::DeleteApprovals>>,
    ) -> axum::Router {
        let surface = code_mode.map(|code_mode| {
            Arc::new(CodeModeSurface {
                tools: Arc::new(agent_code_mode::inbound::toolset::user_toolset()),
                service: code_mode.service,
                cognition: None,
            })
        });
        let mut config =
            StreamableHttpServerConfig::default().with_allowed_hosts(["localhost".to_owned()]);
        config.legacy_session_mode = false;
        config.json_response = true;
        let service = StreamableHttpService::new(
            move || {
                let service = catalog_service_with(catalog()).with_held_deletes(held.clone());
                Ok(match &surface {
                    Some(surface) => service.with_code_mode(surface.clone()),
                    None => service,
                })
            },
            Arc::new(LocalSessionManager::default()),
            config,
        );
        // Stands in for the bearer middleware's user id; each request carries
        // its caller as the middleware would leave it.
        axum::Router::new()
            .nest_service("/mcp", service)
            .layer(axum::middleware::from_fn(
                |mut request: axum::extract::Request, next: axum::middleware::Next| async move {
                    let user = request.headers()["x-user"].to_str().unwrap().to_owned();
                    request
                        .extensions_mut()
                        .insert(MacroUserIdStr::try_from_email(&user).unwrap());
                    next.run(request).await
                },
            ))
    }

    async fn rpc(
        app: axum::Router,
        user: &str,
        method: &str,
        params: serde_json::Value,
    ) -> serde_json::Value {
        rpc_as(app, user, Some(ToolCaller::ApiKey), method, params).await
    }

    /// An RPC the bearer middleware authenticated as `caller`.
    async fn rpc_as(
        app: axum::Router,
        user: &str,
        caller: Option<ToolCaller>,
        method: &str,
        params: serde_json::Value,
    ) -> serde_json::Value {
        let mut request = Request::builder();
        if let Some(caller) = caller {
            request = request.extension(caller);
        }
        let response = app
            .oneshot(
                request
                    .method("POST")
                    .uri("/mcp")
                    .header("host", "localhost")
                    .header("x-user", user)
                    .header("content-type", "application/json")
                    .header("accept", "application/json, text/event-stream")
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
        let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn mcp_client(name: &str) -> Option<ToolCaller> {
        Some(ToolCaller::McpClient {
            name: Some(name.to_owned()),
        })
    }

    #[tokio::test]
    async fn chatgpt_lists_standard_tools() {
        let app = app(Arc::new(Runs::default()));
        let listed = rpc_as(
            app.clone(),
            USER,
            mcp_client("ChatGPT"),
            "tools/list",
            serde_json::json!({}),
        )
        .await;
        assert_eq!(tool_names(&listed), CHATGPT_TOOLS);

        let nameless = rpc_as(
            app.clone(),
            USER,
            Some(ToolCaller::McpClient { name: None }),
            "tools/list",
            serde_json::json!({}),
        )
        .await;
        assert_eq!(tool_names(&nameless), CHATGPT_TOOLS);

        let other = rpc_as(
            app,
            USER,
            mcp_client("Claude"),
            "tools/list",
            serde_json::json!({}),
        )
        .await;
        assert!(tool_names(&other).contains(&"ExecuteCode".to_owned()));
    }

    #[tokio::test]
    async fn chatgpt_cannot_call_a_hidden_tool() {
        let response = rpc_as(
            app(Arc::new(Runs::default())),
            USER,
            mcp_client("ChatGPT"),
            "tools/call",
            serde_json::json!({"name": "BashCodeExecution", "arguments": {}}),
        )
        .await;
        assert!(
            response["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("not found")),
            "{response}"
        );
    }

    #[tokio::test]
    async fn chatgpt_calls_native_tools_directly() {
        for caller in [
            mcp_client("ChatGPT"),
            Some(ToolCaller::McpClient { name: None }),
        ] {
            let response = rpc_as(
                app(Arc::new(Runs::default())),
                USER,
                caller,
                "tools/call",
                serde_json::json!({"name": "NameSearch", "arguments": {}}),
            )
            .await;
            assert_eq!(
                response["result"]["structuredContent"],
                serde_json::json!({"ok": true}),
                "{response}"
            );
        }
    }

    /// The MCP spec makes `structuredContent` an object. A tool that answers
    /// with a list is sent as text only: opencode, the sandboxed coder's
    /// client, refused every array (production stress test, 2026-11-19),
    /// while the text other clients read stays the same JSON.
    #[tokio::test]
    async fn a_list_result_is_spec_valid_for_every_client() {
        for caller in [
            Some(ToolCaller::ApiKey),
            mcp_client("opencode"),
            mcp_client("Claude"),
        ] {
            let response = rpc_as(
                app_offering(None),
                USER,
                caller,
                "tools/call",
                serde_json::json!({"name": "ListCalendarEvents", "arguments": {}}),
            )
            .await;
            let result = &response["result"];
            assert!(
                result
                    .get("structuredContent")
                    .is_none_or(serde_json::Value::is_object),
                "{response}"
            );
            assert_eq!(result["isError"], false, "{response}");
            let text = result["content"][0]["text"].as_str().expect("a text block");
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(text).unwrap(),
                serde_json::json!([{"id": "e1"}, {"id": "e2"}]),
            );
        }
    }

    #[tokio::test]
    async fn chatgpt_cannot_run_code() {
        let runs = Arc::new(Runs::default());
        let response = rpc_as(
            app(runs.clone()),
            USER,
            mcp_client("ChatGPT"),
            "tools/call",
            serde_json::json!({"name": "ExecuteCode", "arguments": {"source": "1"}}),
        )
        .await;
        assert!(
            response["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("not found")),
            "{response}"
        );
        assert!(runs.0.lock().unwrap().is_empty());
    }

    fn tool_names(response: &serde_json::Value) -> Vec<String> {
        let mut names: Vec<String> = response["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    }

    /// Under prepaid AI the public server refuses `ExecuteCode`, so code mode
    /// is not offered there: a client lists the standard tools, each admitted
    /// and charged on its own call. Without prepaid, upstream's code mode.
    #[tokio::test]
    async fn a_prepaid_deployment_keeps_every_client_in_standard_mode() {
        let offer = |prepaid| {
            crate::public_mcp::offered_code_mode(
                Some(crate::public_mcp::PublicCodeMode {
                    service: Arc::new(Runs::default()),
                }),
                prepaid,
            )
        };

        let prepaid = rpc(
            app_offering(offer(true)),
            USER,
            "tools/list",
            serde_json::json!({}),
        )
        .await;
        let names = tool_names(&prepaid);
        for standard in ["NameSearch", "ReadContent"] {
            assert!(names.iter().any(|name| name == standard), "{names:?}");
        }
        for code in ["DescribeCodeTools", "ExecuteCode", "ReadCodeDocs"] {
            assert!(!names.iter().any(|name| name == code), "{names:?}");
        }

        let upstream = rpc(
            app_offering(offer(false)),
            USER,
            "tools/list",
            serde_json::json!({}),
        )
        .await;
        assert_eq!(
            tool_names(&upstream),
            ["DescribeCodeTools", "ExecuteCode", "ReadCodeDocs"]
        );
    }

    #[tokio::test]
    async fn every_client_but_chatgpt_sees_code_mode_tools_and_instructions() {
        let app = app(Arc::new(Runs::default()));

        let listed = rpc(app.clone(), USER, "tools/list", serde_json::json!({})).await;
        assert_eq!(
            tool_names(&listed),
            ["DescribeCodeTools", "ExecuteCode", "ReadCodeDocs"]
        );
        for leaked in DIRECT_TOOLS {
            assert!(
                !tool_names(&listed).iter().any(|name| name == leaked),
                "{leaked} must not appear on the code-mode catalog"
            );
        }

        let initialize = serde_json::json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"},
        });
        let listed = rpc(app.clone(), USER, "initialize", initialize.clone()).await;
        let code_mode_instructions = listed["result"]["instructions"].as_str().unwrap();
        assert!(code_mode_instructions.contains("Code mode is on"));
        assert!(code_mode_instructions.contains("ExecuteCode"));
        assert!(code_mode_instructions.contains("DescribeCodeTools"));
        for leaked in [
            "NameSearch",
            "ReadContent",
            "ContentSearch",
            "Direct tools remain",
        ] {
            assert!(
                !code_mode_instructions.contains(leaked),
                "code-mode initialize must not advertise {leaked}"
            );
        }
        let chatgpt = rpc_as(app, USER, mcp_client("ChatGPT"), "initialize", initialize).await;
        let chatgpt_instructions = chatgpt["result"]["instructions"].as_str().unwrap();
        assert!(!chatgpt_instructions.contains("Code mode is on"));
        assert!(chatgpt_instructions.contains("ContentSearch"));
        assert!(chatgpt_instructions.contains("NameSearch"));
    }

    #[tokio::test]
    async fn execute_code_runs_as_the_caller() {
        let runs = Arc::new(Runs::default());
        let app = app(runs.clone());
        let call = serde_json::json!({
            "name": "ExecuteCode",
            "arguments": {"source": "export async function main() { return {data: 1}; }"},
        });

        let listed = rpc(app.clone(), USER, "tools/call", call).await;
        assert_eq!(listed["result"]["structuredContent"]["status"], "succeeded");
        assert_eq!(
            *runs.0.lock().unwrap(),
            [(
                format!("macro|{USER}"),
                "export async function main() { return {data: 1}; }".to_owned()
            )]
        );
    }

    /// `ExecuteCode` runs for exactly the caller the middleware
    /// authenticated, one per kind, so its credential can be minted for it.
    #[tokio::test]
    async fn execute_code_runs_for_each_kind_of_caller() {
        let runs = Arc::new(Runs::default());
        let app = app(runs.clone());
        let call = serde_json::json!({
            "name": "ExecuteCode",
            "arguments": {"source": "export async function main() { return {data: 1}; }"},
        });
        let callers = [
            ToolCaller::Agent(BotId::TEST_A),
            ToolCaller::McpClient {
                name: Some("Claude Code".to_owned()),
            },
            ToolCaller::ApiKey,
        ];

        for caller in callers.clone() {
            rpc_as(app.clone(), USER, Some(caller), "tools/call", call.clone()).await;
        }

        assert_eq!(*runs.1.lock().unwrap(), callers);
    }

    #[tokio::test]
    async fn managed_mcp_provenance_reaches_code_mode_but_external_callers_have_none() {
        let runs = Arc::new(Runs::default());
        let session = uuid::Uuid::now_v7();
        let external = app(runs.clone());
        let managed = external.clone().layer(axum::Extension(
            mcp_auth_proxy::inbound::middleware::ManagedAgentSession(session),
        ));
        let call = serde_json::json!({"name": "ExecuteCode", "arguments": {"source": "export async function main() { return {data: 1}; }"}});
        rpc_as(
            managed,
            USER,
            Some(ToolCaller::Agent(BotId::TEST_A)),
            "tools/call",
            call.clone(),
        )
        .await;
        rpc_as(external, USER, Some(ToolCaller::ApiKey), "tools/call", call).await;
        assert_eq!(*runs.2.lock().unwrap(), [Some(session), None]);
    }

    /// A request the middleware left without a caller runs nothing.
    #[tokio::test]
    async fn execute_code_without_a_caller_runs_nothing() {
        let runs = Arc::new(Runs::default());
        let app = app(runs.clone());
        let call = serde_json::json!({
            "name": "ExecuteCode",
            "arguments": {"source": "export async function main() { return {data: 1}; }"},
        });

        let response = rpc_as(app, USER, None, "tools/call", call).await;

        assert!(response.get("error").is_some());
        assert!(runs.1.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn unlisted_native_tools_are_refused_in_code_mode() {
        // A person's own MCP client gets the direct tools beside code mode
        // (`an_oauth_client_lists_and_calls_direct_tools_beside_code_mode`).
        for (caller, name) in [
            (Some(ToolCaller::ApiKey), "NameSearch"),
            (Some(ToolCaller::ApiKey), "ManageAgentSession"),
            (Some(ToolCaller::Agent(BotId::TEST_A)), "NameSearch"),
        ] {
            let response = rpc_as(
                app(Arc::new(Runs::default())),
                USER,
                caller,
                "tools/call",
                serde_json::json!({"name": name, "arguments": {}}),
            )
            .await;
            assert!(
                response["error"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("not available in code mode")),
                "{name}: {response}"
            );
        }
    }

    /// A person's own MCP client (OAuth) lists and calls the direct tools
    /// beside code mode, approved by its own prompt: an invitation, an
    /// update to an event and publishing run as the person's approved call.
    /// An API key and an agent keep code mode alone, and the client's
    /// instructions say to make such changes with the direct tool.
    #[tokio::test]
    async fn an_oauth_client_lists_and_calls_direct_tools_beside_code_mode() {
        let app = || {
            app_offering_with(
                super::outward_direct::catalog,
                Some(crate::public_mcp::PublicCodeMode {
                    service: Arc::new(Runs::default()),
                }),
            )
        };
        let listed = rpc_as(
            app(),
            USER,
            mcp_client("Claude Code"),
            "tools/list",
            serde_json::json!({}),
        )
        .await;
        let names = tool_names(&listed);
        for tool in [
            "InviteTeamMember",
            "UpdateCalendarEvent",
            "PublishApp",
            "ExecuteCode",
            "DescribeCodeTools",
            "ReadCodeDocs",
        ] {
            assert!(names.iter().any(|name| name == tool), "{tool}: {names:?}");
        }
        for tool in ["InviteTeamMember", "UpdateCalendarEvent", "PublishApp"] {
            let called = rpc_as(
                app(),
                USER,
                mcp_client("Claude Code"),
                "tools/call",
                serde_json::json!({"name": tool, "arguments": {}}),
            )
            .await;
            assert_eq!(
                called["result"]["structuredContent"],
                serde_json::json!({"personApproved": true}),
                "{tool}: {called}"
            );
        }
        let initialize = serde_json::json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"},
        });
        let started = rpc_as(
            app(),
            USER,
            mcp_client("Claude Code"),
            "initialize",
            initialize,
        )
        .await;
        let instructions = started["result"]["instructions"].as_str().unwrap();
        assert!(instructions.contains("Code mode is on"));
        assert!(instructions.contains("The direct tools are listed too"));

        for caller in [
            Some(ToolCaller::ApiKey),
            Some(ToolCaller::Agent(BotId::TEST_A)),
        ] {
            let listed = rpc_as(
                app(),
                USER,
                caller.clone(),
                "tools/list",
                serde_json::json!({}),
            )
            .await;
            assert_eq!(
                tool_names(&listed),
                ["DescribeCodeTools", "ExecuteCode", "ReadCodeDocs"],
                "{caller:?}"
            );
        }
    }

    /// Stands in for the held-approval store: answers that the call waits
    /// for the person until `approved`, then runs it once, and records each
    /// call it was asked about.
    #[derive(Default)]
    struct HeldForPerson {
        approved: std::sync::atomic::AtomicBool,
        asked: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl crate::public_mcp::held_deletes::DeleteApprovals for HeldForPerson {
        async fn admit(
            &self,
            _user: &MacroUserIdStr<'static>,
            tool: &str,
            _arguments: &serde_json::Value,
            _requester: Option<String>,
        ) -> crate::public_mcp::held_deletes::DeleteAdmission {
            self.asked.lock().unwrap().push(tool.to_owned());
            if self.approved.swap(false, std::sync::atomic::Ordering::SeqCst) {
                return crate::public_mcp::held_deletes::DeleteAdmission::RunTool;
            }
            crate::public_mcp::held_deletes::DeleteAdmission::Answer {
                text: "Waiting for your approval: https://macro.com/app/approvals/held-1".to_owned(),
                details: serde_json::json!({"status": "waiting_for_approval"}),
            }
        }
    }

    /// An API key or an agent token with no session (no egress card) never
    /// publishes an app on its own word: the call waits for the person's
    /// approval in the workspace, runs once they approve, and publishing
    /// again (after an edit) waits again. With nothing to hold it, it is
    /// refused.
    #[tokio::test]
    async fn publishing_without_a_person_waits_for_a_held_approval() {
        for caller in [
            Some(ToolCaller::ApiKey),
            Some(ToolCaller::Agent(BotId::TEST_A)),
        ] {
            let held = Arc::new(HeldForPerson::default());
            let app = || {
                app_holding(
                    super::outward_direct::catalog,
                    None,
                    Some(held.clone() as Arc<dyn crate::public_mcp::held_deletes::DeleteApprovals>),
                )
            };
            let publish = || serde_json::json!({"name": "PublishApp", "arguments": {}});

            let waiting = rpc_as(app(), USER, caller.clone(), "tools/call", publish()).await;
            assert_eq!(waiting["result"]["isError"], true, "{caller:?}: {waiting}");
            assert!(
                waiting["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("/app/approvals/"),
                "{caller:?}: {waiting}"
            );
            assert_eq!(
                waiting["result"]["structuredContent"]["status"],
                "waiting_for_approval"
            );

            held.approved
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let ran = rpc_as(app(), USER, caller.clone(), "tools/call", publish()).await;
            assert_eq!(
                ran["result"]["structuredContent"],
                serde_json::json!({"personApproved": true}),
                "{caller:?}: {ran}"
            );

            // Publishing again asks again.
            let again = rpc_as(app(), USER, caller.clone(), "tools/call", publish()).await;
            assert_eq!(again["result"]["isError"], true, "{caller:?}: {again}");
            assert_eq!(
                *held.asked.lock().unwrap(),
                ["PublishApp", "PublishApp", "PublishApp"]
            );

            let unheld = rpc_as(
                app_holding(super::outward_direct::catalog, None, None),
                USER,
                caller.clone(),
                "tools/call",
                publish(),
            )
            .await;
            assert!(
                unheld["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .starts_with("Nothing was sent"),
                "{caller:?}: {unheld}"
            );
        }
    }

    #[tokio::test]
    async fn native_tools_are_callable_without_a_code_runner() {
        let service = StreamableHttpService::new(
            || Ok(catalog_service()),
            Arc::new(LocalSessionManager::default()),
            {
                let mut config = StreamableHttpServerConfig::default()
                    .with_allowed_hosts(["localhost".to_owned()]);
                config.legacy_session_mode = false;
                config.json_response = true;
                config
            },
        );
        let app =
            axum::Router::new()
                .nest_service("/mcp", service)
                .layer(axum::middleware::from_fn(
                    |mut request: axum::extract::Request, next: axum::middleware::Next| async move {
                        request
                            .extensions_mut()
                            .insert(MacroUserIdStr::try_from_email(USER).unwrap());
                        next.run(request).await
                    },
                ));
        let response = rpc_as(
            app,
            USER,
            mcp_client("Claude"),
            "tools/call",
            serde_json::json!({"name": "NameSearch", "arguments": {}}),
        )
        .await;
        assert_eq!(
            response["result"]["structuredContent"],
            serde_json::json!({"ok": true}),
            "{response}"
        );
    }

    /// Who each call of the stand-in coder ran for.
    static DISPATCHED_FOR: std::sync::LazyLock<Mutex<Vec<String>>> =
        std::sync::LazyLock::new(|| Mutex::new(Vec::new()));

    #[derive(Deserialize, schemars::JsonSchema)]
    #[schemars(title = "DispatchCodingAgent", description = "Start the coder.")]
    struct DispatchCodingAgent {}
    impl ToolAnnotated for DispatchCodingAgent {
        const ANNOTATIONS: ToolAnnotations =
            ToolAnnotations::destructive("Dispatch coding agent").with_open_world();
    }
    #[async_trait::async_trait]
    impl ai_toolset::AsyncTool<()> for DispatchCodingAgent {
        type Output = serde_json::Value;
        async fn call(
            &self,
            _: ai_toolset::ServiceContext<()>,
            request: ai_toolset::RequestContext,
        ) -> ai_toolset::ToolResult<Self::Output> {
            DISPATCHED_FOR
                .lock()
                .unwrap()
                .push(request.user_id.to_string());
            Ok(serde_json::json!({"agentSessionId": "started"}))
        }
    }

    /// The write gate: records every write it is asked to charge.
    #[derive(Default)]
    struct WriteGate(Mutex<Vec<String>>);
    impl crate::public_mcp::agent_actions::ActionGate for WriteGate {
        fn admit<'a>(
            &'a self,
            _: &'a str,
            tool: &'a str,
            _: authentication_service_client::amalgament_agent_actions::AgentActionUnits,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<
                            authentication_service_client::amalgament_agent_actions::AgentActionAdmission,
                            (),
                        >,
                    > + Send
                    + 'a,
            >,
        >{
            self.0.lock().unwrap().push(tool.to_owned());
            Box::pin(async {
                Ok(
                    authentication_service_client::amalgament_agent_actions::AgentActionAdmission::Allowed {
                        action: None,
                    },
                )
            })
        }
        fn finish<'a>(
            &'a self,
            _: &'a str,
            _: uuid::Uuid,
            _: bool,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
            Box::pin(async {})
        }
    }

    /// The AI credit check: allows everyone and records who was checked.
    #[derive(Default)]
    struct CreditCheck(Mutex<Vec<String>>);
    impl ai_billing::AiAdmissionService for CreditCheck {
        fn admit<'a>(
            &'a self,
            user: &'a MacroUserIdStr<'_>,
            _: ai_billing::AiFeature,
        ) -> ai_billing::AdmissionFuture<'a> {
            self.0.lock().unwrap().push(user.to_string());
            Box::pin(async { Ok(()) })
        }
    }

    /// Owner decision 2026-11-19: a connected agent on a metered deployment
    /// (standard mode, agent actions on), ChatGPT included, starts the
    /// sandboxed coder as the person it authenticated as, with that person's
    /// AI credit checked and no write charged; code runs stay refused.
    #[tokio::test]
    async fn a_connected_agent_dispatches_the_coder_as_its_person() {
        const CALLER: &str = "coder-caller@example.com";
        let gate = Arc::new(WriteGate::default());
        let credit = Arc::new(CreditCheck::default());
        let actions = Arc::new(
            crate::public_mcp::agent_actions::AgentActions::new(
                Some(gate.clone() as Arc<dyn crate::public_mcp::agent_actions::ActionGate>),
                None,
            )
            .with_session_credit(credit.clone() as Arc<dyn ai_billing::AiAdmissionService>),
        );
        let service = StreamableHttpService::new(
            move || {
                Ok(AuthenticatedToolService::new(
                    Arc::new(
                        AsyncToolCollection::new()
                            .add_tool::<DispatchCodingAgent, ()>()
                            .add_tool::<BashCodeExecution, ()>(),
                    ),
                    (),
                    "https://macro.com".to_owned(),
                    url::Url::parse("https://static-file-service.macro.com").unwrap(),
                    McpAnalytics::disabled(),
                )
                .with_agent_actions(actions.clone()))
            },
            Arc::new(LocalSessionManager::default()),
            {
                let mut config = StreamableHttpServerConfig::default()
                    .with_allowed_hosts(["localhost".to_owned()]);
                config.legacy_session_mode = false;
                config.json_response = true;
                config
            },
        );
        let app =
            axum::Router::new()
                .nest_service("/mcp", service)
                .layer(axum::middleware::from_fn(
                    |mut request: axum::extract::Request, next: axum::middleware::Next| async move {
                        request
                            .extensions_mut()
                            .insert(MacroUserIdStr::try_from_email(CALLER).unwrap());
                        next.run(request).await
                    },
                ));

        for (client, listed_tools) in [
            (
                "claude-code",
                vec!["BashCodeExecution", "DispatchCodingAgent"],
            ),
            ("ChatGPT", vec!["DispatchCodingAgent"]),
        ] {
            let listed = rpc_as(
                app.clone(),
                CALLER,
                mcp_client(client),
                "tools/list",
                serde_json::json!({}),
            )
            .await;
            assert_eq!(tool_names(&listed), listed_tools, "{client}");

            let dispatched = rpc_as(
                app.clone(),
                CALLER,
                mcp_client(client),
                "tools/call",
                serde_json::json!({"name": "DispatchCodingAgent", "arguments": {}}),
            )
            .await;
            assert_eq!(
                dispatched["result"]["structuredContent"],
                serde_json::json!({"agentSessionId": "started"}),
                "{client}: {dispatched}"
            );

            for code_run in ["ExecuteCode", "BashCodeExecution"] {
                let refused = rpc_as(
                    app.clone(),
                    CALLER,
                    mcp_client(client),
                    "tools/call",
                    serde_json::json!({"name": code_run, "arguments": {"source": "1"}}),
                )
                .await;
                assert_eq!(
                    refused["result"]["content"][0]["text"],
                    crate::public_mcp::agent_actions::shown_refusal(
                        crate::public_mcp::agent_actions::BLOCKED_TEXT
                    ),
                    "{client} {code_run}: {refused}"
                );
            }
        }
        // Each session was opened for the authenticated person, who owns it
        // and pays for its sandbox time and model calls; their AI credit was
        // checked first, and no write was charged.
        let caller = format!("macro|{CALLER}");
        assert_eq!(
            *DISPATCHED_FOR.lock().unwrap(),
            [caller.clone(), caller.clone()]
        );
        assert_eq!(*credit.0.lock().unwrap(), [caller.clone(), caller]);
        assert_eq!(
            *gate.0.lock().unwrap(),
            Vec::<String>::new(),
            "no write charged"
        );
    }

    /// Which routine tools ran, and for whom.
    static ROUTINE_CALLS: std::sync::LazyLock<Mutex<Vec<(&'static str, String)>>> =
        std::sync::LazyLock::new(|| Mutex::new(Vec::new()));

    macro_rules! routine_stand_in {
        ($name:ident, $title:literal, $annotations:expr, $output:expr) => {
            #[derive(Deserialize, schemars::JsonSchema)]
            #[schemars(title = $title, description = "A routine tool.")]
            struct $name {}
            impl ToolAnnotated for $name {
                const ANNOTATIONS: ToolAnnotations = $annotations;
            }
            #[async_trait::async_trait]
            impl ai_toolset::AsyncTool<()> for $name {
                type Output = serde_json::Value;
                async fn call(
                    &self,
                    _: ai_toolset::ServiceContext<()>,
                    request: ai_toolset::RequestContext,
                ) -> ai_toolset::ToolResult<Self::Output> {
                    ROUTINE_CALLS
                        .lock()
                        .unwrap()
                        .push(($title, request.user_id.to_string()));
                    Ok($output)
                }
            }
        };
    }
    routine_stand_in!(
        CreateRoutine,
        "CreateRoutine",
        ToolAnnotations::additive("Create routine"),
        serde_json::json!({"id": "routine"})
    );
    routine_stand_in!(
        RunRoutine,
        "RunRoutine",
        ToolAnnotations::additive("Run routine"),
        serde_json::json!({"started": true})
    );
    routine_stand_in!(
        DeleteRoutine,
        "DeleteRoutine",
        ToolAnnotations::destructive("Delete routine").with_idempotent(),
        serde_json::json!({"routineId": "routine"})
    );

    /// Owner decision 2026-11-19: over MCP a person's agent creates and runs
    /// their own routine as them, with their credit checked and no write
    /// charged; deleting one is sent to the workspace to confirm, and code
    /// runs stay refused.
    #[tokio::test]
    async fn a_connected_agent_creates_and_runs_a_routine_as_its_person() {
        const CALLER: &str = "routine-caller@example.com";
        let gate = Arc::new(WriteGate::default());
        let credit = Arc::new(CreditCheck::default());
        let actions = Arc::new(
            crate::public_mcp::agent_actions::AgentActions::new(
                Some(gate.clone() as Arc<dyn crate::public_mcp::agent_actions::ActionGate>),
                None,
            )
            .with_session_credit(credit.clone() as Arc<dyn ai_billing::AiAdmissionService>),
        );
        let service = StreamableHttpService::new(
            move || {
                Ok(AuthenticatedToolService::new(
                    Arc::new(
                        AsyncToolCollection::new()
                            .add_tool::<CreateRoutine, ()>()
                            .add_tool::<RunRoutine, ()>()
                            .add_tool::<DeleteRoutine, ()>(),
                    ),
                    (),
                    "https://macro.com".to_owned(),
                    url::Url::parse("https://static-file-service.macro.com").unwrap(),
                    McpAnalytics::disabled(),
                )
                .with_agent_actions(actions.clone()))
            },
            Arc::new(LocalSessionManager::default()),
            {
                let mut config = StreamableHttpServerConfig::default()
                    .with_allowed_hosts(["localhost".to_owned()]);
                config.legacy_session_mode = false;
                config.json_response = true;
                config
            },
        );
        let app =
            axum::Router::new()
                .nest_service("/mcp", service)
                .layer(axum::middleware::from_fn(
                    |mut request: axum::extract::Request, next: axum::middleware::Next| async move {
                        request
                            .extensions_mut()
                            .insert(MacroUserIdStr::try_from_email(CALLER).unwrap());
                        next.run(request).await
                    },
                ));
        let call = |name: &'static str| {
            let app = app.clone();
            async move {
                rpc_as(
                    app,
                    CALLER,
                    mcp_client("claude-code"),
                    "tools/call",
                    serde_json::json!({"name": name, "arguments": {}}),
                )
                .await
            }
        };

        let created = call("CreateRoutine").await;
        assert_eq!(
            created["result"]["structuredContent"],
            serde_json::json!({"id": "routine"}),
            "{created}"
        );
        let ran = call("RunRoutine").await;
        assert_eq!(
            ran["result"]["structuredContent"],
            serde_json::json!({"started": true}),
            "{ran}"
        );
        let deleted = call("DeleteRoutine").await;
        assert_eq!(
            deleted["result"]["content"][0]["text"],
            crate::public_mcp::agent_actions::shown_refusal(
                crate::public_mcp::agent_actions::CONFIRM_DELETE_IN_WORKSPACE
            ),
            "{deleted}"
        );
        let code_run = call("ExecuteCode").await;
        assert_eq!(
            code_run["result"]["content"][0]["text"],
            crate::public_mcp::agent_actions::shown_refusal(
                crate::public_mcp::agent_actions::BLOCKED_TEXT
            ),
            "{code_run}"
        );

        let caller = format!("macro|{CALLER}");
        assert_eq!(
            *ROUTINE_CALLS.lock().unwrap(),
            [
                ("CreateRoutine", caller.clone()),
                ("RunRoutine", caller.clone())
            ],
            "the delete never ran"
        );
        assert_eq!(*credit.0.lock().unwrap(), [caller.clone(), caller]);
        assert_eq!(
            *gate.0.lock().unwrap(),
            Vec::<String>::new(),
            "no write charged"
        );
    }

    #[test]
    fn code_mode_tools_meet_directory_requirements() {
        for (name, tool) in agent_code_mode::inbound::toolset::user_toolset()
            .tools
            .iter()
        {
            let annotations = mcp_annotations(&tool.annotations);
            assert!(annotations.title.is_some(), "{name} has no display title");
            assert!(annotations.read_only_hint.is_some(), "{name}");
            assert!(annotations.destructive_hint.is_some(), "{name}");
        }
    }

    struct NoCredentials;
    #[async_trait::async_trait]
    impl agent_code_mode::domain::UserExecutionCredentials for NoCredentials {
        async fn issue(
            &self,
            _: &MacroUserIdStr<'static>,
            _: &ToolCaller,
            _: Option<uuid::Uuid>,
        ) -> Result<code_execution::domain::RunEnvironment, CodeModeError> {
            Ok(code_execution::domain::RunEnvironment::default())
        }
    }

    #[tokio::test]
    #[ignore = "requires pinned Deno runtime"]
    async fn a_user_runs_real_javascript_over_mcp() {
        let scratch = tempfile::tempdir().unwrap();
        let path = tokio::process::Command::new("which")
            .arg("deno")
            .output()
            .await
            .unwrap();
        assert!(path.status.success(), "Deno 2.9.6 must be on PATH");
        let deno = code_execution::outbound::deno::DenoRunner::new(
            String::from_utf8(path.stdout).unwrap().trim().into(),
            scratch.path().to_owned(),
            128,
        )
        .await
        .unwrap();
        let runner = code_execution::domain::ExecutionService::new(
            Arc::new(deno),
            code_execution::domain::Limits::default(),
        )
        .unwrap();
        let app = app(Arc::new(agent_code_mode::domain::UserCodeModeService::new(
            Arc::new(runner),
            Arc::new(NoCredentials),
        )));

        let succeeded = rpc(
            app.clone(),
            USER,
            "tools/call",
            serde_json::json!({
                "name": "ExecuteCode",
                "arguments": {"source": "export async function main({macro, session}) { return {data: {sdk: typeof macro.documents, session: session ?? null, sum: [1, 2, 3].reduce((a, b) => a + b)}}; }"},
            }),
        )
        .await;
        let receipt = &succeeded["result"]["structuredContent"];
        assert_eq!(receipt["status"], "succeeded", "{succeeded}");
        assert_eq!(
            receipt["result"],
            serde_json::json!({"data": {"sdk": "object", "session": null, "sum": 6}})
        );

        let failed = rpc(
            app,
            USER,
            "tools/call",
            serde_json::json!({
                "name": "ExecuteCode",
                "arguments": {"source": "export async function main({macro}) { return {data: await macro.noSuchEntity.list()}; }"},
            }),
        )
        .await;
        let receipt = &failed["result"]["structuredContent"];
        assert_eq!(receipt["status"], "failed", "{failed}");
        assert!(
            receipt["error"].as_str().unwrap().contains("TypeError"),
            "{failed}"
        );
    }
}

mod managed_sandbox;

mod direct_catalog;

/// Only a managed session's agent call, which its egress already carded,
/// counts as approved here; an agent token with no session (a code-mode
/// run, an agent teammate's own key), an API key and an OAuth client are
/// told apart.
#[test]
fn only_an_egress_carded_agent_call_counts_as_carded() {
    let managed = |caller: ToolCaller| {
        let mut extensions = call_extensions(Some(caller.clone()), &[]);
        if let Some(parts) = extensions.get_mut::<http::request::Parts>() {
            parts
                .extensions
                .insert(mcp_auth_proxy::inbound::middleware::ManagedAgentSession(
                    uuid::Uuid::now_v7(),
                ));
        }
        egress_carded(&extensions, &caller)
    };
    assert!(managed(ToolCaller::Agent(BotId::TEST_A)));
    assert!(!managed(ToolCaller::ApiKey));
    let agent = ToolCaller::Agent(BotId::TEST_A);
    assert!(!egress_carded(
        &call_extensions(Some(agent.clone()), &[]),
        &agent
    ));
    // An OAuth client is approved by its own prompt, not by the egress.
    let client = ToolCaller::McpClient { name: None };
    assert!(person_asks_first(&client));
    assert!(!person_asks_first(&agent));
    assert!(!person_asks_first(&ToolCaller::ApiKey));
    // A managed session's outward call is not held again here.
    assert!(outward_without_person(
        "SendConfirmedEmail",
        &serde_json::json!({})
    ));
}

/// Outward tools a person's own MCP client calls directly: each answers
/// whether it ran as the person's approved call.
mod outward_direct {
    use super::*;
    use ai_toolset::{ToolAnnotated, ToolAnnotations};

    macro_rules! outward_tool {
        ($name:ident, $title:literal) => {
            #[derive(serde::Deserialize, schemars::JsonSchema)]
            #[schemars(title = $title, description = "An outward change.")]
            pub(super) struct $name {}
            impl ToolAnnotated for $name {
                const ANNOTATIONS: ToolAnnotations = ToolAnnotations::destructive($title);
            }
            #[async_trait::async_trait]
            impl ai_toolset::AsyncTool<()> for $name {
                type Output = serde_json::Value;
                async fn call(
                    &self,
                    _: ai_toolset::ServiceContext<()>,
                    request: ai_toolset::RequestContext,
                ) -> ai_toolset::ToolResult<Self::Output> {
                    Ok(serde_json::json!({"personApproved": request.person_approved}))
                }
            }
        };
    }
    outward_tool!(InviteTeamMember, "InviteTeamMember");
    outward_tool!(UpdateCalendarEvent, "UpdateCalendarEvent");
    outward_tool!(PublishApp, "PublishApp");

    pub(super) fn catalog() -> Arc<AsyncToolCollection<()>> {
        Arc::new(
            AsyncToolCollection::new()
                .add_tool::<InviteTeamMember, ()>()
                .add_tool::<UpdateCalendarEvent, ()>()
                .add_tool::<PublishApp, ()>(),
        )
    }
}
