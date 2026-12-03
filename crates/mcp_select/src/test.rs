use super::*;
use mcp_client::domain::models::McpServerRecord;
use pipedream_mcp::domain::models::{McpServer, PipedreamConnection};
use std::sync::Mutex;

mod combined_tools;

const SLACK: ConnectorRef<'static> = ConnectorRef {
    pipedream_app_slugs: &["slack", "slack_v2"],
    native_server_url: "https://mcp.slack.com/mcp",
};

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str("macro|test@example.com").unwrap()
}

#[derive(Default)]
struct FakeStore {
    connections: Vec<PipedreamConnection>,
    native_records: Vec<McpServerRecord>,
}

impl ConnectionStore for FakeStore {
    type Err = ();

    async fn save(&self, _: &PipedreamConnection) -> Result<(), Self::Err> {
        panic!("selection must not save connections")
    }

    async fn load(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &str,
    ) -> Result<Option<PipedreamConnection>, Self::Err> {
        panic!("selection must list connections")
    }

    async fn delete(&self, _: &MacroUserIdStr<'static>, _: &str) -> Result<(), Self::Err> {
        panic!("selection must not delete connections")
    }

    async fn list(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> Result<Vec<PipedreamConnection>, Self::Err> {
        assert_eq!(user, &self::user());
        Ok(self.connections.clone())
    }
}

impl McpServerStore for FakeStore {
    type Err = ();

    async fn save(&self, _: &McpServerRecord) -> Result<(), Self::Err> {
        panic!("selection must not save native servers")
    }

    async fn load(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &str,
    ) -> Result<Option<McpServerRecord>, Self::Err> {
        panic!("selection must list native servers")
    }

    async fn delete(&self, _: &MacroUserIdStr<'static>, _: &str) -> Result<(), Self::Err> {
        panic!("selection must not delete native servers")
    }

    async fn list(&self, _: &MacroUserIdStr<'static>) -> Result<Vec<McpServerRecord>, Self::Err> {
        Ok(self.native_records.clone())
    }
}

#[derive(Default)]
struct FakeConnection {
    attempts: Mutex<Vec<String>>,
}

impl McpConnection for FakeConnection {
    fn is_configured(&self) -> bool {
        true
    }

    async fn connect(&self, record: &PipedreamConnection) -> anyhow::Result<McpServer> {
        self.attempts.lock().unwrap().push(record.app_slug.clone());
        // Exercise selection without a live MCP transport. Failed sessions
        // are skipped by PipedreamToolSet, but must not try another alias.
        anyhow::bail!("synthetic connection failure")
    }
}

fn connections(slugs: &[&str]) -> Vec<PipedreamConnection> {
    slugs
        .iter()
        .map(|slug| PipedreamConnection {
            user_id: user(),
            app_slug: (*slug).to_string(),
            server_name: "Slack".to_string(),
            account_id: format!("apn_{slug}"),
            enabled: true,
            provider: pipedream_mcp::domain::models::ConnectionProvider::Pipedream,
        })
        .collect()
}

fn selector(slugs: &[&str]) -> McpToolSelector<FakeStore, FakeStore, FakeConnection> {
    let store = Arc::new(FakeStore {
        connections: connections(slugs),
        ..Default::default()
    });
    McpToolSelector::new(
        store.clone(),
        local_http(),
        store,
        Arc::new(FakeConnection::default()),
    )
}

#[tokio::test]
async fn unconfigured_pipedream_preserves_native_connector_selection() {
    let connectors = [
        SLACK,
        ConnectorRef {
            pipedream_app_slugs: &["notion"],
            native_server_url: "https://mcp.notion.com/mcp",
        },
        ConnectorRef {
            pipedream_app_slugs: &["linear"],
            native_server_url: "https://mcp.linear.app/mcp",
        },
    ];
    let store = Arc::new(FakeStore {
        connections: connections(&["slack", "notion", "linear"]),
        native_records: connectors
            .iter()
            .map(|connector| McpServerRecord {
                user_id: user(),
                url: connector.native_server_url.to_string(),
                server_name: connector.pipedream_app_slugs[0].to_string(),
                credentials: None,
                // Only exercise routing; no live server should be contacted.
                enabled: false,
            })
            .collect(),
    });
    let selector = McpToolSelector::new(
        store.clone(),
        local_http(),
        store,
        Arc::new(None::<Arc<FakeConnection>>),
    );

    assert!(matches!(
        selector.user_toolset(&user()).await,
        UserMcpTools::Pipedream(_)
    ));
    for connector in connectors {
        assert!(matches!(
            selector
                .connector_toolset(&user(), connector)
                .await
                .unwrap(),
            None
        ));
        assert!(
            !selector
                .connector_connected(&user(), connector)
                .await
                .unwrap(),
            "stored Pipedream accounts must not report a usable connection"
        );
    }
}

#[tokio::test]
async fn configured_optional_pipedream_remains_available() {
    let configured = selector(&["slack"]);
    let selector = McpToolSelector::new(
        configured.native_store,
        configured.native_http,
        configured.pipedream_store,
        Arc::new(Some(configured.pipedream_connection)),
    );

    assert!(matches!(
        selector.connector_toolset(&user(), SLACK).await.unwrap(),
        Some(UserMcpTools::Pipedream(_))
    ));
    assert!(selector.connector_connected(&user(), SLACK).await.unwrap());
}

#[test]
fn matches_only_declared_slugs() {
    assert!(SLACK.matches_pipedream_slug("slack"));
    assert!(SLACK.matches_pipedream_slug("slack_v2"));
    for slug in ["slack_bot", "Slack", "slack_v", "linear", ""] {
        assert!(!SLACK.matches_pipedream_slug(slug), "{slug}");
    }
    assert!(
        !ConnectorRef {
            pipedream_app_slugs: &[],
            ..SLACK
        }
        .matches_pipedream_slug("slack")
    );
}

#[tokio::test]
async fn either_slack_alias_is_connected_and_selected() {
    for slug in SLACK.pipedream_app_slugs {
        let selector = selector(&["linear", slug]);
        assert!(selector.connector_connected(&user(), SLACK).await.unwrap());
        let tools = selector.connector_toolset(&user(), SLACK).await.unwrap();
        assert!(matches!(tools, Some(UserMcpTools::Pipedream(_))));
        assert_eq!(
            *selector.pipedream_connection.attempts.lock().unwrap(),
            [*slug]
        );
    }
}

#[tokio::test]
async fn selects_only_first_preferred_alias_regardless_of_store_order() {
    for slugs in [["slack", "slack_v2"], ["slack_v2", "slack"]] {
        for preference in [["slack", "slack_v2"], ["slack_v2", "slack"]] {
            let selector = selector(&slugs);
            let connector = ConnectorRef {
                pipedream_app_slugs: &preference,
                ..SLACK
            };
            assert!(
                selector
                    .connector_connected(&user(), connector)
                    .await
                    .unwrap()
            );
            let tools = selector
                .connector_toolset(&user(), connector)
                .await
                .unwrap();
            assert!(matches!(tools, Some(UserMcpTools::Pipedream(_))));
            assert_eq!(
                *selector.pipedream_connection.attempts.lock().unwrap(),
                [preference[0]],
            );
        }
    }
}

#[tokio::test]
async fn unrelated_or_missing_connections_do_not_match() {
    for slugs in [vec!["linear", "slack_bot"], vec![]] {
        let selector = selector(&slugs);
        assert!(!selector.connector_connected(&user(), SLACK).await.unwrap());
        assert!(
            selector
                .connector_toolset(&user(), SLACK)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            selector
                .pipedream_connection
                .attempts
                .lock()
                .unwrap()
                .is_empty()
        );
    }
}

#[tokio::test]
async fn empty_alias_list_does_not_match() {
    let selector = selector(&["slack", "slack_v2"]);
    let connector = ConnectorRef {
        pipedream_app_slugs: &[],
        ..SLACK
    };
    assert!(
        !selector
            .connector_connected(&user(), connector)
            .await
            .unwrap()
    );
    assert!(
        selector
            .connector_toolset(&user(), connector)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        selector
            .pipedream_connection
            .attempts
            .lock()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn native_status_survives_unrelated_pipedream_connection() {
    let mut selector = selector(&["stripe"]);
    selector.native_store = Arc::new(FakeStore {
        connections: vec![],
        native_records: vec![McpServerRecord {
            user_id: user(),
            url: SLACK.native_server_url.into(),
            server_name: "Renamed".into(),
            enabled: true,
            credentials: Some(
                serde_json::from_value(
                    serde_json::json!({"client_id":"test", "token_response":null}),
                )
                .unwrap(),
            ),
        }],
    });
    assert!(selector.connector_connected(&user(), SLACK).await.unwrap());
}

#[tokio::test]
async fn disabled_pipedream_is_not_connected_or_dispatched() {
    let mut selector = selector(&["slack"]);
    let mut records = selector.pipedream_store.connections.clone();
    records[0].enabled = false;
    selector.pipedream_store = Arc::new(FakeStore {
        connections: records,
        native_records: vec![],
    });
    assert!(!selector.connector_connected(&user(), SLACK).await.unwrap());
    assert!(
        selector
            .connector_toolset(&user(), SLACK)
            .await
            .unwrap()
            .is_none()
    );
}

// Real MCP clients against a local JSON-RPC server exercise discovery and
// dispatch on both stacks without requiring third-party credentials.
async fn mock_mcp(axum::Json(request): axum::Json<serde_json::Value>) -> axum::response::Response {
    use axum::response::IntoResponse;
    let Some(id) = request.get("id") else {
        return axum::http::StatusCode::ACCEPTED.into_response();
    };
    let result = match request["method"].as_str().unwrap_or_default() {
        "initialize" => serde_json::json!({
            "protocolVersion": "2025-03-26", "capabilities": {"tools": {}},
            "serverInfo": {"name": "test", "version": "1"}
        }),
        "tools/list" => serde_json::json!({"tools":[{
            "name":"ping", "description":"Test tool", "inputSchema":{"type":"object","properties":{}}
        }]}),
        "tools/call" => {
            serde_json::json!({"content":[{"type":"text","text":"pong"}], "isError":false})
        }
        _ => serde_json::json!({}),
    };
    axum::Json(serde_json::json!({"jsonrpc":"2.0", "id":id, "result":result})).into_response()
}

struct HttpConnection(String);
impl McpConnection for HttpConnection {
    fn is_configured(&self) -> bool {
        true
    }

    async fn connect(&self, _: &PipedreamConnection) -> anyhow::Result<McpServer> {
        use rmcp::ServiceExt;
        Ok(mcp_client::domain::models::client_info()
            .serve(rmcp::transport::StreamableHttpClientTransport::from_uri(
                self.0.clone(),
            ))
            .await?)
    }
}

#[tokio::test]
async fn mixed_stack_discovers_and_dispatches_both_and_deduplicates_names() {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new().route("/mcp", axum::routing::post(mock_mcp)),
            )
            .await
            .unwrap();
        });
        for hosted_name in ["Hosted", "Native"] {
            let store = Arc::new(FakeStore {
                connections: vec![PipedreamConnection {
                    user_id: user(),
                    app_slug: "stripe".into(),
                    server_name: hosted_name.into(),
                    account_id: "test".into(),
                    enabled: true,
                    provider: pipedream_mcp::domain::models::ConnectionProvider::Pipedream,
                }],
                native_records: vec![McpServerRecord {
                    user_id: user(),
                    url: url.clone(),
                    server_name: "Native".into(),
                    credentials: None,
                    enabled: true,
                }],
            });
            let selector = McpToolSelector::new(
                store.clone(),
                local_http(),
                store,
                Arc::new(HttpConnection(url.clone())),
            );
            let tools = selector.user_toolset(&user()).await;
            assert!(matches!(tools, UserMcpTools::Mixed { .. }));
            let catalog = tools.catalog();
            assert_eq!(catalog.len(), if hosted_name == "Hosted" { 2 } else { 1 });
            assert_eq!(
                ToolSet::<()>::request_schemas(&tools).unwrap().len(),
                catalog.len()
            );
            for tool in catalog {
                let result = tools
                    .dispatch_tool_call(
                        (),
                        RequestContext::new(user()),
                        &tool.name,
                        &serde_json::json!({}),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                assert!(result.to_string().contains("pong"));
            }
        }
        server.abort();
    })
    .await
    .expect("local MCP discovery must not hang");
}

fn local_http() -> McpHttp {
    McpHttp::new(mcp_client::outbound::guarded_http::AddressPolicy::AnyAddress).unwrap()
}

/// Records what the toolset asked of the sharing gate; refuses while
/// `revoked` is set, and cannot record a pending call while `unrecordable`.
#[derive(Default)]
struct FakeGate {
    revoked: std::sync::atomic::AtomicBool,
    unrecordable: std::sync::atomic::AtomicBool,
    asked: Mutex<Vec<(String, String, String)>>,
    events: Mutex<Vec<String>>,
}

const OWNER: &str = "macro|owner@example.com";

fn shared_github() -> pipedream_mcp::domain::models::SharedConnection {
    pipedream_mcp::domain::models::SharedConnection {
        share_id: uuid::Uuid::from_u128(1),
        connection: PipedreamConnection {
            user_id: MacroUserIdStr::parse_from_str(OWNER).unwrap(),
            app_slug: "github".into(),
            server_name: "GitHub".into(),
            account_id: "ca_owner".into(),
            enabled: true,
            provider: pipedream_mcp::domain::models::ConnectionProvider::Pipedream,
        },
        mode: pipedream_mcp::domain::models::ShareMode::ReadWrite,
    }
}

#[async_trait::async_trait]
impl ShareGate for FakeGate {
    async fn shared_with(
        &self,
        _: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Vec<pipedream_mcp::domain::models::SharedConnection>> {
        Ok(vec![shared_github()])
    }

    async fn authorize(
        &self,
        request: pipedream_mcp::domain::service::sharing::ConnectionUse<'_>,
    ) -> Result<
        pipedream_mcp::domain::service::sharing::UseGrant,
        pipedream_mcp::domain::service::sharing::UseRefusal,
    > {
        self.asked.lock().unwrap().push((
            request.principal.to_string(),
            request.owner.to_string(),
            request.action.to_owned(),
        ));
        if self.revoked.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(pipedream_mcp::domain::service::sharing::UseRefusal::NotShared);
        }
        // Allowing a call records it as pending; with the log down, the
        // call is refused instead.
        if self.unrecordable.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(pipedream_mcp::domain::service::sharing::UseRefusal::NotRecorded);
        }
        self.events
            .lock()
            .unwrap()
            .push(format!("pending {}", request.action));
        Ok(pipedream_mcp::domain::service::sharing::UseGrant::Shared {
            shared: shared_github(),
            read_only: false,
            use_id: uuid::Uuid::now_v7(),
        })
    }

    async fn finish(&self, _: uuid::Uuid, outcome: pipedream_mcp::domain::models::UseOutcome) {
        self.events
            .lock()
            .unwrap()
            .push(format!("finish {outcome:?}"));
    }

    async fn record(&self, record: pipedream_mcp::domain::models::ShareUse) {
        assert_eq!(record.owner_id.as_ref(), OWNER);
        self.events
            .lock()
            .unwrap()
            .push(format!("record {} {:?}", record.tool, record.outcome));
    }
}

async fn shared_toolset(
    gate: Arc<FakeGate>,
) -> (UserMcpTools, String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new().route("/mcp", axum::routing::post(mock_mcp)),
        )
        .await
        .unwrap();
    });
    let store = Arc::new(FakeStore::default());
    let selector = McpToolSelector::new(
        store.clone(),
        local_http(),
        store,
        Arc::new(HttpConnection(url)),
    )
    .with_sharing(gate);
    let tools = selector.user_toolset(&user()).await;
    let catalog = tools.catalog();
    assert_eq!(catalog.len(), 1, "the shared app's tools load");
    let name = catalog[0].name.clone();
    (tools, name, server)
}

#[tokio::test]
async fn every_call_to_a_shared_connection_passes_the_gate_and_is_recorded() {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let gate = Arc::new(FakeGate::default());
        let (tools, name, server) = shared_toolset(gate.clone()).await;

        let ran = tools
            .dispatch_tool_call(
                (),
                RequestContext::new(user()),
                &name,
                &serde_json::json!({}),
            )
            .await
            .unwrap()
            .unwrap();
        assert!(ran.to_string().contains("pong"));

        // Revoked after the toolset was built: the next call is refused
        // before it reaches the app.
        gate.revoked
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let refused = tools
            .dispatch_tool_call(
                (),
                RequestContext::new(user()),
                &name,
                &serde_json::json!({}),
            )
            .await
            .unwrap()
            .expect_err("a revoked share refuses");
        assert!(refused.description.contains("no longer shared"));

        assert_eq!(
            *gate.asked.lock().unwrap(),
            vec![(user().to_string(), OWNER.to_owned(), "ping".to_owned()); 2]
        );
        // The write share's call was on record before it was sent.
        assert_eq!(
            *gate.events.lock().unwrap(),
            ["pending ping", "finish Ok", "record ping Refused"]
        );
        server.abort();
    })
    .await
    .expect("local MCP discovery must not hang");
}

#[tokio::test]
async fn a_write_share_call_that_cannot_be_recorded_is_not_sent() {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let gate = Arc::new(FakeGate::default());
        let (tools, name, server) = shared_toolset(gate.clone()).await;
        gate.unrecordable
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let refused = tools
            .dispatch_tool_call(
                (),
                RequestContext::new(user()),
                &name,
                &serde_json::json!({}),
            )
            .await
            .unwrap()
            .expect_err("an unrecorded write call is refused");
        assert!(refused.description.contains("could not be recorded"));
        assert!(gate.events.lock().unwrap().is_empty());
        server.abort();
    })
    .await
    .expect("local MCP discovery must not hang");
}
