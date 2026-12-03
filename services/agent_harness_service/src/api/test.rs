use super::{
    EGRESS_GATEWAY_PATH_PREFIX, GATEWAY_PATH_PREFIX, egress_app, health_router,
    mount_at_root_and_prefix, mount_code_projects,
};
use agent_egress::domain::error::EgressError;
use agent_egress::domain::model::{
    EgressTarget, GitEndpoint, GitService, McpDestination, McpServerSlug, ProxyRequest,
    ProxyResponse, SessionToken,
};
use agent_egress::domain::service::EgressService;
use agent_egress::inbound::axum_router::EgressRouterState;
use agent_session::domain::coding_agents::{
    CodingAgent, CodingAgentError, CodingAgentService, DispatchCodingAgentRequest,
    DispatchedCodingAgent,
};
use agent_session::domain::routines::{
    PrepareRoutineSession, PreparedRoutineSession, PromptRoutineSession, RoutineActionStatus,
    RoutinePromptAccepted, RoutineSessionAction, RoutineSessionError, RoutineSessions,
    ValidateRoutineSession, ValidatedRoutineSession,
};
use agent_session::inbound::routine_sessions::{RoutineSessionsState, routine_sessions_router};
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use macro_authorization::{
    INTERNAL_API_KEY_HEADER, InternalAuthConfig, MacroAuthorizationServiceImpl,
    MacroAuthorizationState, NoBotAuthorizer, NoUserApiKeyAuthorizer, NoopMacroAuthJwtValidator,
};
use std::{
    pin::Pin,
    sync::{Arc, Mutex},
};
use tower::ServiceExt;

/// Team lookup for the mount test: every caller is on no team.
struct NoTeam;
#[async_trait::async_trait]
impl code_projects::inbound::axum_router::ProjectTeamLookup for NoTeam {
    async fn caller_team(
        &self,
        _: &macro_user_id::user_id::MacroUserIdStr<'_>,
    ) -> Result<Option<uuid::Uuid>, code_projects::domain::models::CodeProjectError> {
        Ok(None)
    }
}

/// The real project routes, as `main` builds them, over adapters that are
/// never reached: an unauthenticated or teamless call stops before them.
fn real_code_projects_router() -> axum::Router {
    use code_projects::outbound::{
        artifacts_rest::ArtifactsRest, git_writer::GitWriter, pg_code_repo::PgCodeRepo,
        secret_scanner::PatternSecretScanner,
    };
    let service = code_projects::domain::service::CodeProjectService::new(
        Arc::new(PgCodeRepo::new(
            sqlx::PgPool::connect_lazy("postgres://unused.invalid/none").unwrap(),
        )),
        Arc::new(ArtifactsRest::new("account", "unused".into()).unwrap()),
        Arc::new(GitWriter::new(
            std::env::temp_dir().join("code-projects-unused"),
        )),
        Arc::new(PatternSecretScanner),
        "test".into(),
    );
    let auth = MacroAuthorizationServiceImpl::new(
        NoopMacroAuthJwtValidator,
        InternalAuthConfig {
            api_key: "internal-test-key".into(),
            default_user_id: Some("macro|test@example.com".into()),
        },
        NoBotAuthorizer,
        NoUserApiKeyAuthorizer,
    );
    code_projects::inbound::axum_router::mounted_projects_router(
        code_projects::inbound::axum_router::ProjectRouterState::new(
            Arc::new(service),
            Arc::new(NoTeam),
            MacroAuthorizationState::new(Arc::new(auth)),
        ),
    )
}

#[tokio::test]
async fn code_projects_are_mounted_at_api_root_and_require_auth() {
    let app = mount_code_projects(
        axum::Router::new().nest(
            "/agent-sessions",
            axum::Router::new().route("/{id}", axum::routing::get(|| async { StatusCode::OK })),
        ),
        real_code_projects_router(),
    );
    let call = |uri: &str, internal: bool| {
        let mut request = Request::builder().uri(uri);
        if internal {
            request = request.header(INTERNAL_API_KEY_HEADER, "internal-test-key");
        }
        app.clone().oneshot(request.body(Body::empty()).unwrap())
    };
    for uri in [
        "/code/projects",
        "/code/projects/00000000-0000-0000-0000-000000000001/files",
    ] {
        // 401, not 404: the routes exist at the root and want a caller.
        assert_eq!(
            call(uri, false).await.unwrap().status(),
            StatusCode::UNAUTHORIZED,
            "{uri}"
        );
        // A signed-in caller on no team sees nothing.
        assert_eq!(
            call(uri, true).await.unwrap().status(),
            StatusCode::NOT_FOUND,
            "{uri}"
        );
    }
    // Not nested under the session routes.
    assert_eq!(
        call("/agent-sessions/code/projects", false)
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[derive(Default)]
struct RoutineSessionsSpy(Mutex<Vec<String>>);

impl RoutineSessionsSpy {
    fn deny<T>(&self, owner: impl ToString) -> Result<T, RoutineSessionError> {
        self.0.lock().unwrap().push(owner.to_string());
        Err(RoutineSessionError::Forbidden)
    }
}

impl RoutineSessions for RoutineSessionsSpy {
    async fn validate(
        &self,
        command: ValidateRoutineSession,
    ) -> Result<ValidatedRoutineSession, RoutineSessionError> {
        self.deny(command.owner)
    }

    async fn prepare(
        &self,
        command: PrepareRoutineSession,
    ) -> Result<PreparedRoutineSession, RoutineSessionError> {
        self.deny(command.selection.owner)
    }

    async fn prompt(
        &self,
        command: PromptRoutineSession,
    ) -> Result<RoutinePromptAccepted, RoutineSessionError> {
        self.deny(command.action.owner)
    }

    async fn status(
        &self,
        command: RoutineSessionAction,
    ) -> Result<RoutineActionStatus, RoutineSessionError> {
        self.deny(command.owner)
    }

    async fn cancel(&self, command: RoutineSessionAction) -> Result<(), RoutineSessionError> {
        self.deny(command.owner)
    }
}

#[tokio::test]
async fn routine_sessions_preserve_internal_auth_and_owner_at_both_mounts() {
    let service = Arc::new(RoutineSessionsSpy::default());
    let auth = MacroAuthorizationServiceImpl::new(
        NoopMacroAuthJwtValidator,
        InternalAuthConfig {
            api_key: "internal-test-key".into(),
            default_user_id: None,
        },
        NoBotAuthorizer,
        NoUserApiKeyAuthorizer,
    );
    let app = mount_at_root_and_prefix(
        routine_sessions_router(RoutineSessionsState::new(
            service.clone(),
            MacroAuthorizationState::new(Arc::new(auth)),
        )),
        GATEWAY_PATH_PREFIX,
    );
    let owner = "macro|routine-owner@example.com";
    let selection = serde_json::json!({
        "owner": owner, "bot_id": "01900000-0000-7000-8000-000000000001", "model": null,
    });
    let action = serde_json::json!({
        "owner": owner, "bot_id": "01900000-0000-7000-8000-000000000001",
        "session_id": "01900000-0000-7000-8000-000000000002",
        "action_id": "01900000-0000-7000-8000-000000000003",
    });
    for prefix in ["", GATEWAY_PATH_PREFIX] {
        for (operation, command) in [
            ("validate", selection.clone()),
            (
                "prepare",
                serde_json::json!({"selection": selection, "session_id": action["session_id"]}),
            ),
            (
                "prompt",
                serde_json::json!({"action": action, "prompt": "private prompt"}),
            ),
            ("status", action.clone()),
            ("cancel", action.clone()),
        ] {
            for key in [None, Some("wrong"), Some("internal-test-key")] {
                let before = service.0.lock().unwrap().len();
                let mut request = Request::builder()
                    .method("POST")
                    .uri(format!("{prefix}/internal/routine-sessions/{operation}"))
                    .header("content-type", "application/json");
                if let Some(key) = key {
                    request = request.header(INTERNAL_API_KEY_HEADER, key);
                }
                let response = app
                    .clone()
                    .oneshot(request.body(Body::from(command.to_string())).unwrap())
                    .await
                    .unwrap();
                if key == Some("internal-test-key") {
                    assert_eq!(response.status(), StatusCode::FORBIDDEN);
                    let bytes = axum::body::to_bytes(response.into_body(), 1024)
                        .await
                        .unwrap();
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
                        serde_json::json!({"code": "forbidden"})
                    );
                    assert_eq!(service.0.lock().unwrap().last().unwrap(), owner);
                    assert_eq!(service.0.lock().unwrap().len(), before + 1);
                } else {
                    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
                    assert_eq!(service.0.lock().unwrap().len(), before);
                }
            }
        }
    }
}

#[tokio::test]
async fn health_is_reachable_at_root_and_gateway_prefix() {
    for path in ["/health", "/agent-harness/health"] {
        let response = mount_at_root_and_prefix(
            health_router(tokio::sync::watch::channel(true).1),
            GATEWAY_PATH_PREFIX,
        )
        .oneshot(
            Request::builder()
                .uri(path)
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
}

#[tokio::test]
async fn unprefixed_unknown_path_is_not_rewritten_onto_the_prefix() {
    let response = mount_at_root_and_prefix(
        health_router(tokio::sync::watch::channel(true).1),
        GATEWAY_PATH_PREFIX,
    )
    .oneshot(
        Request::builder()
            .uri("/missing")
            .method("GET")
            .body(Body::empty())
            .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn health_fails_while_the_command_bus_is_disconnected() {
    let response = health_router(tokio::sync::watch::channel(false).1)
        .oneshot(
            Request::builder()
                .uri("/health")
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[derive(Default)]
struct EgressSpy {
    seen: Mutex<Vec<(String, EgressTarget, String)>>,
}

impl EgressService for EgressSpy {
    async fn proxy(
        &self,
        token: &SessionToken,
        target: EgressTarget,
        request: ProxyRequest,
    ) -> Result<ProxyResponse, EgressError> {
        self.seen.lock().unwrap().push((
            token.as_str().to_owned(),
            target,
            request.uri().to_string(),
        ));
        // Distinguish a request dispatched to the service from a routing or
        // authentication refusal without needing an upstream HTTP client.
        Err(EgressError::RequestTooLarge)
    }
}

#[tokio::test]
async fn egress_health_is_reachable_directly_and_through_the_gateway() {
    let service = Arc::new(EgressSpy::default());
    let app = egress_app(EgressRouterState::new(Arc::clone(&service)));
    for path in ["/health", "/agent-harness-egress/health"] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
    assert!(service.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn gateway_egress_preserves_tokens_targets_and_git_query_strings() {
    for (method, path, authorization, target) in [
        (
            "POST",
            "/mcp/datadog",
            "Bearer session",
            EgressTarget::McpServer(McpDestination::Connected(
                McpServerSlug::parse("datadog").unwrap(),
            )),
        ),
        (
            "DELETE",
            "/mcp-macro",
            "Bearer session",
            EgressTarget::McpServer(McpDestination::Macro),
        ),
        (
            "GET",
            "/git/info/refs?service=git-upload-pack",
            // Basic x:session, as sent by Git's credential helper.
            "Basic eDpzZXNzaW9u",
            EgressTarget::GitHubGit {
                endpoint: GitEndpoint::InfoRefs {
                    service: GitService::UploadPack,
                },
            },
        ),
        (
            "POST",
            "/git/git-receive-pack",
            "Basic eDpzZXNzaW9u",
            EgressTarget::GitHubGit {
                endpoint: GitEndpoint::ReceivePack,
            },
        ),
    ] {
        for prefix in ["", "/agent-harness-egress"] {
            let service = Arc::new(EgressSpy::default());
            let response = egress_app(EgressRouterState::new(Arc::clone(&service)))
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(format!("{prefix}{path}"))
                        .header("authorization", authorization)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
            assert_eq!(
                *service.seen.lock().unwrap(),
                [("session".to_owned(), target.clone(), path.to_owned())]
            );
        }
    }
}

#[tokio::test]
async fn gateway_egress_keeps_authentication_and_git_basic_challenge() {
    let service = Arc::new(EgressSpy::default());
    for path in [
        "/mcp/datadog",
        "/mcp-macro",
        "/git/info/refs?service=git-upload-pack",
    ] {
        let response = egress_app(EgressRouterState::new(Arc::clone(&service)))
            .oneshot(
                Request::builder()
                    .uri(format!("/agent-harness-egress{path}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            response.headers().contains_key("www-authenticate"),
            path.starts_with("/git/")
        );
    }
    assert!(service.seen.lock().unwrap().is_empty());
}

impl CodingAgentService for RoutineSessionsSpy {
    fn list_updates(
        &self,
        user_id: macro_user_id::user_id::MacroUserIdStr<'static>,
    ) -> Pin<
        Box<
            dyn Future<
                    Output = Result<agent_session::domain::updates::AgentUpdates, CodingAgentError>,
                > + Send
                + '_,
        >,
    > {
        Box::pin(async move {
            self.0.lock().unwrap().push(user_id.to_string());
            Err(CodingAgentError::Forbidden)
        })
    }
    fn create(
        &self,
        command: DispatchCodingAgentRequest,
    ) -> Pin<Box<dyn Future<Output = Result<DispatchedCodingAgent, CodingAgentError>> + Send + '_>>
    {
        self.dispatch(command)
    }

    fn list(
        &self,
        user_id: macro_user_id::user_id::MacroUserIdStr<'static>,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<CodingAgent>, CodingAgentError>> + Send + '_>> {
        Box::pin(async move {
            self.0.lock().unwrap().push(user_id.to_string());
            Err(CodingAgentError::Forbidden)
        })
    }

    fn dispatch(
        &self,
        command: DispatchCodingAgentRequest,
    ) -> Pin<Box<dyn Future<Output = Result<DispatchedCodingAgent, CodingAgentError>> + Send + '_>>
    {
        Box::pin(async move {
            self.0.lock().unwrap().push(command.user_id.to_string());
            Err(CodingAgentError::Forbidden)
        })
    }
}

#[tokio::test]
async fn coding_agent_commands_keep_internal_auth_and_user_at_both_mounts() {
    use agent_session::inbound::coding_agents::{CodingAgentsState, coding_agents_router};

    let service = Arc::new(RoutineSessionsSpy::default());
    let auth = MacroAuthorizationServiceImpl::new(
        NoopMacroAuthJwtValidator,
        InternalAuthConfig {
            api_key: "internal-test-key".into(),
            default_user_id: None,
        },
        NoBotAuthorizer,
        NoUserApiKeyAuthorizer,
    );
    let app = mount_at_root_and_prefix(
        coding_agents_router(CodingAgentsState::new(
            service.clone(),
            MacroAuthorizationState::new(Arc::new(auth)),
        )),
        GATEWAY_PATH_PREFIX,
    );
    let user_id = "macro|coding-owner@example.com";
    for prefix in ["", GATEWAY_PATH_PREFIX] {
        for (operation, command) in [
            ("list", serde_json::json!({"user_id":user_id})),
            (
                "dispatch",
                serde_json::json!({
                    "user_id":user_id,
                    "agent_id":"01900000-0000-7000-8000-000000000001",
                    "prompt":"Fix the regression",
                }),
            ),
        ] {
            for key in [None, Some("wrong"), Some("internal-test-key")] {
                let before = service.0.lock().unwrap().len();
                let mut request = Request::builder()
                    .method("POST")
                    .uri(format!("{prefix}/internal/coding-agents/{operation}"))
                    .header("content-type", "application/json");
                if let Some(key) = key {
                    request = request.header(INTERNAL_API_KEY_HEADER, key);
                }
                let response = app
                    .clone()
                    .oneshot(request.body(Body::from(command.to_string())).unwrap())
                    .await
                    .unwrap();
                if key == Some("internal-test-key") {
                    assert_eq!(response.status(), StatusCode::FORBIDDEN);
                    assert_eq!(service.0.lock().unwrap().last().unwrap(), user_id);
                    assert_eq!(service.0.lock().unwrap().len(), before + 1);
                } else {
                    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
                    assert_eq!(service.0.lock().unwrap().len(), before);
                }
            }
        }
    }
}

/// Stand-ins for the Anthropic gateway's routes at their real paths
/// (`anthropic_gateway::router`): each answers 200, so a 404 means the
/// listener does not serve the path.
fn anthropic_gateway_stand_in() -> axum::Router {
    let ok = || async { "served" };
    axum::Router::new()
        .route("/anthropic/v1/messages", axum::routing::post(ok))
        .route(
            "/anthropic/v1/messages/count_tokens",
            axum::routing::post(ok),
        )
        .route("/anthropic/{*rest}", axum::routing::any(ok))
        .route("/brain/anthropic/v1/messages", axum::routing::post(ok))
        .route(
            "/brain/anthropic/v1/messages/count_tokens",
            axum::routing::post(ok),
        )
        .route("/brain/anthropic/{*rest}", axum::routing::any(ok))
}

const UNMETERED_MODEL_PATHS: [&str; 4] = [
    "/anthropic/v1/messages",
    "/anthropic/v1/messages/count_tokens",
    "/brain/anthropic/v1/messages",
    "/brain/anthropic/v1/messages/count_tokens",
];

async fn egress_listener_status(prepaid: bool, path: &str) -> axum::http::StatusCode {
    let gateways =
        super::egress_model_gateways(anthropic_gateway_stand_in(), axum::Router::new(), prepaid);
    let app = super::egress_listener_app(
        Arc::new(EgressSpy::default()),
        axum::Router::new(),
        gateways,
    );
    app.oneshot(
        Request::builder()
            .method("POST")
            .uri(path)
            .body(Body::from("{}"))
            .unwrap(),
    )
    .await
    .unwrap()
    .status()
}

/// A prepaid deployment's egress listener serves no route that forwards a
/// model call first and records its usage after, at the root or under the
/// gateway prefix, whatever key is configured.
#[tokio::test]
async fn under_prepaid_the_egress_listener_serves_no_unmetered_model_route() {
    for path in UNMETERED_MODEL_PATHS {
        for path in [
            path.to_owned(),
            format!("{EGRESS_GATEWAY_PATH_PREFIX}{path}"),
        ] {
            assert_eq!(
                egress_listener_status(true, &path).await,
                axum::http::StatusCode::NOT_FOUND,
                "{path}"
            );
        }
    }
}

/// Without prepaid the same listener still serves them, so the test above
/// is about the prepaid switch and not about a missing mount.
#[tokio::test]
async fn without_prepaid_the_egress_listener_serves_the_anthropic_gateway() {
    for path in UNMETERED_MODEL_PATHS {
        assert_eq!(
            egress_listener_status(false, path).await,
            axum::http::StatusCode::OK,
            "{path}"
        );
    }
}

/// With the sandbox model proxy off (the egress service has no metered
/// models), the egress listener answers the metered model route, at the root
/// and under the gateway prefix, exactly as a path it never served.
#[tokio::test]
async fn sandbox_model_route_off_answers_as_an_unknown_path_on_the_egress_listener() {
    async fn answer(path: &str, auth: Option<&str>) -> (axum::http::StatusCode, Vec<u8>) {
        let app = super::egress_listener_app(
            Arc::new(EgressSpy::default()),
            axum::Router::new(),
            axum::Router::new(),
        );
        let mut request = Request::builder().method("POST").uri(path);
        if let Some(auth) = auth {
            request = request.header("x-api-key", auth);
        }
        let response = app
            .oneshot(request.body(Body::from("{}")).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        (status, body)
    }
    for prefix in ["", EGRESS_GATEWAY_PATH_PREFIX] {
        for auth in [None, Some("session-token")] {
            let off = answer(&format!("{prefix}/model/v1/messages"), auth).await;
            let unknown = answer(&format!("{prefix}/no-such-route/v1/messages"), auth).await;
            assert_eq!(off, unknown, "{prefix} {auth:?}");
            assert_eq!(off.0, axum::http::StatusCode::NOT_FOUND);
        }
    }
}
