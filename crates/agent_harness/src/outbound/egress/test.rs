use super::*;
use agent_session::domain::model::AgentMcpServer;
use mcp_client::domain::models::McpServerRecord;

fn slug(name: &str) -> McpServerSlug {
    McpServerSlug::parse(name).expect("a valid app slug")
}

struct FixedConnections(Vec<pipedream_mcp::domain::models::PipedreamConnection>);

impl ConnectionStore for FixedConnections {
    type Err = std::convert::Infallible;

    async fn save(
        &self,
        _record: &pipedream_mcp::domain::models::PipedreamConnection,
    ) -> Result<(), Self::Err> {
        unreachable!("provisioning never writes")
    }

    async fn load(
        &self,
        _user_id: &MacroUserIdStr<'static>,
        _app_slug: &str,
    ) -> Result<Option<pipedream_mcp::domain::models::PipedreamConnection>, Self::Err> {
        unreachable!("provisioning lists, never loads one")
    }

    async fn delete(
        &self,
        _user_id: &MacroUserIdStr<'static>,
        _app_slug: &str,
    ) -> Result<(), Self::Err> {
        unreachable!("provisioning never deletes")
    }

    async fn list(
        &self,
        _user_id: &MacroUserIdStr<'static>,
    ) -> Result<Vec<pipedream_mcp::domain::models::PipedreamConnection>, Self::Err> {
        Ok(self.0.clone())
    }
}

/// `sentry` is the only overlaid app.
impl ConnectorOverlays for FixedConnections {
    async fn overlays(
        &self,
    ) -> anyhow::Result<Vec<pipedream_mcp::domain::models::ConnectorOverlay>> {
        Ok(vec![pipedream_mcp::domain::models::ConnectorOverlay {
            app_slug: "sentry".to_owned(),
            server_url: "https://mcp.sentry.dev/mcp".to_owned(),
        }])
    }

    async fn overlay(
        &self,
        _app_slug: &str,
    ) -> anyhow::Result<Option<pipedream_mcp::domain::models::ConnectorOverlay>> {
        unreachable!("provisioning lists overlays once")
    }
}

struct FixedServers(Vec<McpServerRecord>);

impl McpServerStore for FixedServers {
    type Err = std::convert::Infallible;

    async fn save(&self, _record: &McpServerRecord) -> Result<(), Self::Err> {
        unreachable!("provisioning never writes")
    }

    async fn load(
        &self,
        _user_id: &MacroUserIdStr<'static>,
        _server_url: &str,
    ) -> Result<Option<McpServerRecord>, Self::Err> {
        unreachable!("provisioning lists, never loads one")
    }

    async fn delete(
        &self,
        _user_id: &MacroUserIdStr<'static>,
        _server_url: &str,
    ) -> Result<(), Self::Err> {
        unreachable!("provisioning never deletes")
    }

    async fn list(
        &self,
        _user_id: &MacroUserIdStr<'static>,
    ) -> Result<Vec<McpServerRecord>, Self::Err> {
        Ok(self.0.clone())
    }
}

fn custom_server(url: &str, name: &str, enabled: bool) -> McpServerRecord {
    McpServerRecord {
        user_id: MacroUserIdStr::try_from_email("owner@example.com").expect("a valid user id"),
        url: url.to_owned(),
        server_name: name.to_owned(),
        credentials: None,
        enabled,
    }
}

fn connection(app_slug: &str, enabled: bool) -> pipedream_mcp::domain::models::PipedreamConnection {
    pipedream_mcp::domain::models::PipedreamConnection {
        user_id: MacroUserIdStr::try_from_email("owner@example.com").expect("a valid user id"),
        app_slug: app_slug.to_owned(),
        server_name: app_slug.to_owned(),
        account_id: format!("apn_{app_slug}"),
        enabled,
        provider: pipedream_mcp::domain::models::ConnectionProvider::Pipedream,
    }
}

/// Provisioning lists the owner's enabled app slugs verbatim - nothing is
/// derived, disabled apps are absent, and an app slug the strict parse
/// refuses is skipped rather than repaired into something dialable.
#[tokio::test]
async fn lists_enabled_app_slugs_verbatim() {
    let provisioner = EgressProvisioner::new(
        Arc::new(FixedConnections(vec![
            connection("linear", true),
            connection("google_sheets", true),
            connection("datadog", false),
            connection("Not A Slug!", true),
        ])),
        Arc::new(FixedServers(vec![])),
        "https://egress.macro.com",
    );

    let provisioned = provisioner
        .provision(
            AgentSessionId::new(),
            &MacroUserIdStr::try_from_email("owner@example.com").expect("a valid user id"),
            &AgentMcpServers::OwnerConnections,
            agent_egress::domain::model::SessionOrigin::Other,
        )
        .await
        .expect("provisioned");

    let slugs: Vec<String> = provisioned
        .sandbox
        .mcp_servers
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(slugs, ["linear", "google_sheets"]);
}

/// `restore` rebuilds the same environment around a token that already
/// exists: nothing is minted, and the server list is read fresh.
#[tokio::test]
async fn restore_wraps_an_existing_token_in_a_fresh_listing() {
    let provisioner = EgressProvisioner::new(
        Arc::new(FixedConnections(vec![connection("linear", true)])),
        Arc::new(FixedServers(vec![])),
        "https://egress.macro.com",
    );

    let restored = provisioner
        .restore(
            &MacroUserIdStr::try_from_email("owner@example.com").expect("a valid user id"),
            "already-minted-token".to_owned(),
            &AgentMcpServers::OwnerConnections,
        )
        .await
        .expect("restored");

    assert_eq!(restored.session_token, "already-minted-token");
    let slugs: Vec<String> = restored
        .mcp_servers
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(slugs, ["linear"]);
}

fn selected(slugs: &[&str]) -> AgentMcpServers {
    AgentMcpServers::Selected {
        servers: slugs
            .iter()
            .map(|slug| AgentMcpServer {
                app_slug: (*slug).to_owned(),
                server_name: (*slug).to_owned(),
            })
            .collect(),
    }
}

/// A selected list is advertised whole, in the agent's order, whatever the
/// owner has connected: an unconnected app is still dialable, because the
/// proxy answers it with a "not connected" tool result rather than refusing
/// it, and a connected-but-unselected app is not offered at all.
#[tokio::test]
async fn a_selected_list_is_advertised_regardless_of_connections() {
    let provisioner = EgressProvisioner::new(
        Arc::new(FixedConnections(vec![
            connection("datadog", true),
            connection("linear", false),
        ])),
        Arc::new(FixedServers(vec![])),
        "https://egress.macro.com",
    );

    let provisioned = provisioner
        .provision(
            AgentSessionId::new(),
            &MacroUserIdStr::try_from_email("owner@example.com").expect("a valid user id"),
            &selected(&["notion", "linear", "Not A Slug!"]),
            agent_egress::domain::model::SessionOrigin::Other,
        )
        .await
        .expect("provisioned");

    let slugs: Vec<String> = provisioned
        .sandbox
        .mcp_servers
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(slugs, ["notion", "linear"]);

    let restored = provisioner
        .restore(
            &MacroUserIdStr::try_from_email("owner@example.com").expect("a valid user id"),
            "already-minted-token".to_owned(),
            &selected(&["notion"]),
        )
        .await
        .expect("restored");
    let slugs: Vec<String> = restored
        .mcp_servers
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(slugs, ["notion"]);
}

/// An explicitly empty selection is the agent author's choice: nothing of the
/// owner's is offered in its place.
#[tokio::test]
async fn an_empty_selection_offers_nothing_of_the_owners() {
    let provisioner = EgressProvisioner::new(
        Arc::new(FixedConnections(vec![connection("datadog", true)])),
        Arc::new(FixedServers(vec![])),
        "https://egress.macro.com",
    );

    let provisioned = provisioner
        .provision(
            AgentSessionId::new(),
            &MacroUserIdStr::try_from_email("owner@example.com").expect("a valid user id"),
            &selected(&[]),
            agent_egress::domain::model::SessionOrigin::Other,
        )
        .await
        .expect("provisioned");
    assert!(provisioned.sandbox.mcp_servers.is_empty());
}

fn egress(slugs: &[&str]) -> SandboxEgress {
    SandboxEgress {
        base_url: "https://egress.macro.com".to_owned(),
        session_token: "session-token".to_owned(),
        mcp_servers: slugs.iter().map(|name| slug(name)).collect(),
        custom_servers: Vec::new(),
        clones_workspace: true,
    }
}

fn listing(url: &str, name: &str) -> CustomMcpServerListing {
    CustomMcpServerListing {
        key: CustomMcpServerKey::for_url(url),
        name: name.to_owned(),
        shared: false,
    }
}

/// The owner's enabled custom servers ride along with their connections,
/// keyed by the digest of their URL rather than the URL itself, and a server
/// the owner turned off is absent. The lapsed-connection case is not
/// distinguished here: the record's credentials never reach the listing.
#[tokio::test]
async fn lists_the_owners_enabled_custom_servers_by_key() {
    let provisioner = EgressProvisioner::new(
        Arc::new(FixedConnections(vec![connection("linear", true)])),
        Arc::new(FixedServers(vec![
            custom_server("https://wiki.example.com/mcp", "Internal wiki", true),
            custom_server("https://old.example.com/mcp", "Retired", false),
        ])),
        "https://egress.macro.com",
    );

    let provisioned = provisioner
        .provision(
            AgentSessionId::new(),
            &MacroUserIdStr::try_from_email("owner@example.com").expect("a valid user id"),
            &AgentMcpServers::OwnerConnections,
            agent_egress::domain::model::SessionOrigin::Other,
        )
        .await
        .expect("provisioned");

    assert_eq!(
        provisioned.sandbox.custom_servers,
        [listing("https://wiki.example.com/mcp", "Internal wiki")]
    );
    let printed = format!("{:?}", provisioned.sandbox);
    assert!(!printed.contains("wiki.example.com"), "{printed}");

    let restored = provisioner
        .restore(
            &MacroUserIdStr::try_from_email("owner@example.com").expect("a valid user id"),
            "already-minted-token".to_owned(),
            &AgentMcpServers::OwnerConnections,
        )
        .await
        .expect("restored");
    assert_eq!(
        restored.custom_servers,
        [listing("https://wiki.example.com/mcp", "Internal wiki")]
    );
}

/// A selected app list is an author's choice of apps; the owner's private
/// servers are not added behind it.
#[tokio::test]
async fn a_selected_list_carries_none_of_the_owners_custom_servers() {
    let provisioner = EgressProvisioner::new(
        Arc::new(FixedConnections(vec![])),
        Arc::new(FixedServers(vec![custom_server(
            "https://wiki.example.com/mcp",
            "Internal wiki",
            true,
        )])),
        "https://egress.macro.com",
    );

    let provisioned = provisioner
        .provision(
            AgentSessionId::new(),
            &MacroUserIdStr::try_from_email("owner@example.com").expect("a valid user id"),
            &selected(&["notion"]),
            agent_egress::domain::model::SessionOrigin::Other,
        )
        .await
        .expect("provisioned");

    assert!(provisioned.sandbox.custom_servers.is_empty());
}

/// Custom servers are advertised after the apps, on the proxy's custom
/// route, under a name reduced to what tool namespaces tolerate - and a
/// name that would repeat an earlier entry, Macro's own included, is made
/// unique with a piece of the server's key rather than dropped or allowed
/// to shadow.
#[test]
fn custom_servers_are_advertised_under_unique_sanitized_names() {
    let mut egress = egress(&["linear"]);
    egress.custom_servers = vec![
        listing("https://wiki.example.com/mcp", "Internal wiki"),
        listing("https://a.example.com/mcp", "macro"),
        listing("https://b.example.com/mcp", "  "),
        listing("https://c.example.com/mcp", "linear"),
        listing("https://d.example.com/mcp", "Internal wiki"),
    ];
    let key = |url: &str| CustomMcpServerKey::for_url(url);

    let entries: Vec<(String, String)> = egress.server_entries().collect();

    let expected_tail = [
        (
            "Internal_wiki".to_owned(),
            key("https://wiki.example.com/mcp"),
        ),
        (
            format!("macro_{}", &key("https://a.example.com/mcp").as_str()[..8]),
            key("https://a.example.com/mcp"),
        ),
        ("custom".to_owned(), key("https://b.example.com/mcp")),
        (
            format!("linear_{}", &key("https://c.example.com/mcp").as_str()[..8]),
            key("https://c.example.com/mcp"),
        ),
        (
            format!(
                "Internal_wiki_{}",
                &key("https://d.example.com/mcp").as_str()[..8]
            ),
            key("https://d.example.com/mcp"),
        ),
    ]
    .map(|(name, key)| (name, format!("https://egress.macro.com/mcp-custom/{key}")));
    assert_eq!(entries[4..], expected_tail);

    let mut names: Vec<&String> = entries.iter().map(|(name, _)| name).collect();
    let total = names.len();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), total, "every advertised name is unique");
    assert!(
        entries.iter().all(|(name, _)| !name.is_empty()),
        "every advertised name is non-empty"
    );
}

/// Every server points at the proxy and carries the session token rather than
/// any upstream credential; Macro's own server leads the list on its own
/// route.
#[test]
fn points_every_acp_server_at_the_proxy() {
    let servers = egress(&["datadog", "linear"]).acp_servers();

    type RenderedServer = (String, String, Vec<(String, String)>);
    let rendered: Vec<RenderedServer> = servers
        .into_iter()
        .map(|server| match server {
            agent_client_protocol::schema::v1::McpServer::Http(http) => (
                http.name,
                http.url,
                http.headers
                    .into_iter()
                    .map(|header| (header.name, header.value))
                    .collect(),
            ),
            other => panic!("every egress server is http transport, got {other:?}"),
        })
        .collect();

    let authorization = vec![(
        "Authorization".to_owned(),
        "Bearer session-token".to_owned(),
    )];
    assert_eq!(
        rendered,
        [
            (
                "macro".to_owned(),
                "https://egress.macro.com/mcp-macro".to_owned(),
                authorization.clone(),
            ),
            (
                "macro_internal".to_owned(),
                "https://egress.macro.com/mcp/internal".to_owned(),
                authorization.clone(),
            ),
            (
                "macro-preview".to_owned(),
                "https://egress.macro.com/mcp-preview".to_owned(),
                authorization.clone(),
            ),
            (
                "datadog".to_owned(),
                "https://egress.macro.com/mcp/datadog".to_owned(),
                authorization.clone(),
            ),
            (
                "linear".to_owned(),
                "https://egress.macro.com/mcp/linear".to_owned(),
                authorization,
            ),
        ]
    );
}

/// An owner with no connected apps still gets Macro's own server.
#[test]
fn an_owner_with_no_connected_apps_still_gets_the_macro_server() {
    let entries: Vec<(String, String)> = egress(&[]).server_entries().collect();

    assert_eq!(
        entries,
        [
            (
                "macro".to_owned(),
                "https://egress.macro.com/mcp-macro".to_owned()
            ),
            (
                "macro_internal".to_owned(),
                "https://egress.macro.com/mcp/internal".to_owned()
            ),
            (
                "macro-preview".to_owned(),
                "https://egress.macro.com/mcp-preview".to_owned()
            )
        ]
    );
}

/// The environment carries the token, so nothing about this value may reach a
/// log.
#[test]
fn the_egress_environment_does_not_print_its_secrets() {
    let egress = egress(&["linear"]);

    let printed = format!("{egress:?}");
    assert!(!printed.contains("session-token"), "{printed}");
    assert!(printed.contains("https://egress.macro.com"), "{printed}");

    let environment: Vec<String> = egress
        .environment()
        .into_iter()
        .map(|(name, _value)| name)
        .collect();
    assert_eq!(
        environment,
        [
            "MACRO_EGRESS_URL".to_owned(),
            "MACRO_SESSION_TOKEN".to_owned()
        ]
    );
}

/// A sandbox with nothing to clone is told so, and only then: every other
/// sandbox keeps exactly the environment it had.
#[test]
fn only_an_empty_workspace_adds_the_clone_switch() {
    let mut egress = egress(&[]);
    egress.clones_workspace = false;
    let environment: Vec<(String, String)> = egress.environment().into_iter().collect();
    assert_eq!(
        environment.last(),
        Some(&("MACRO_WORKSPACE_CLONE".to_owned(), "0".to_owned()))
    );
    assert_eq!(environment.len(), 3);
}

#[test]
fn external_runtime_uses_host_reachable_urls_with_the_existing_session_credential() {
    use agent_client_protocol::schema::v1::McpServer;
    let provisioner = EgressProvisioner::new(
        Arc::new(FixedConnections(vec![])),
        Arc::new(FixedServers(vec![])),
        "http://agent-harness-service:8102",
    )
    .with_external_base_url(Some("http://localhost:28102/".into()));
    let mut sandbox = egress(&["datadog"]);
    let custom = listing("https://wiki.example.com/mcp", "Wiki");
    let custom_path = format!("/mcp-custom/{}", custom.key);
    sandbox.custom_servers.push(custom);
    let servers = provisioner.external_mcp_servers(&sandbox);
    assert_eq!(servers.len(), 5);
    for (server, (name, path)) in servers.iter().zip([
        ("macro", "/mcp-macro"),
        ("macro_internal", "/mcp/internal"),
        ("macro-preview", "/mcp-preview"),
        ("datadog", "/mcp/datadog"),
        ("Wiki", custom_path.as_str()),
    ]) {
        let McpServer::Http(server) = server else {
            panic!("expected HTTP MCP");
        };
        assert_eq!(server.url, format!("http://localhost:28102{path}"));
        assert_eq!(server.name, name);
        assert_eq!(server.headers[0].value, sandbox.authorization_header());
    }
    assert_eq!(sandbox.base_url, "https://egress.macro.com");
}

#[tokio::test]
async fn native_provider_wins_without_hiding_other_hosted_apps() {
    let mut native = custom_server("https://mcp.linear.app/mcp", "Linear", true);
    native.credentials = Some(
        serde_json::from_value(serde_json::json!({"client_id":"test","token_response":null}))
            .unwrap(),
    );
    let provisioner = EgressProvisioner::new(
        Arc::new(FixedConnections(vec![
            connection("linear", true),
            connection("stripe", true),
            connection("slack", true),
            connection("slack_v2", true),
        ])),
        Arc::new(FixedServers(vec![native])),
        "https://egress.macro.com",
    );
    let provisioned = provisioner
        .provision(
            AgentSessionId::new(),
            &MacroUserIdStr::try_from_email("owner@example.com").unwrap(),
            &AgentMcpServers::OwnerConnections,
            agent_egress::domain::model::SessionOrigin::Other,
        )
        .await
        .unwrap();
    assert_eq!(
        provisioned
            .sandbox
            .mcp_servers
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["stripe", "slack"]
    );
    assert_eq!(provisioned.sandbox.custom_servers.len(), 1);
    assert_eq!(provisioned.sandbox.custom_servers[0].name, "Linear");
}

/// A selected overlaid app the owner authorized natively is advertised as
/// that server, not its Pipedream slug; unauthorized, the slug stays so a
/// call answers with a connect prompt.
#[tokio::test]
async fn a_selected_overlaid_app_is_advertised_as_its_native_server_once_connected() {
    let mut authorized = custom_server("https://mcp.sentry.dev/mcp", "Sentry", true);
    authorized.credentials = Some(
        serde_json::from_value(serde_json::json!({"client_id":"test", "token_response":null}))
            .expect("credentials"),
    );
    let owner = MacroUserIdStr::try_from_email("owner@example.com").expect("a valid user id");

    for (servers, expected_slugs, expected_custom) in [
        (vec![authorized.clone()], vec!["notion"], vec!["Sentry"]),
        (
            vec![custom_server("https://mcp.sentry.dev/mcp", "Sentry", true)],
            vec!["sentry", "notion"],
            vec![],
        ),
    ] {
        let provisioner = EgressProvisioner::new(
            Arc::new(FixedConnections(vec![connection("sentry", true)])),
            Arc::new(FixedServers(servers)),
            "https://egress.macro.com",
        );
        let provisioned = provisioner
            .provision(
                AgentSessionId::new(),
                &owner,
                &selected(&["sentry", "notion"]),
                agent_egress::domain::model::SessionOrigin::Other,
            )
            .await
            .expect("provisioned");

        let slugs: Vec<String> = provisioned
            .sandbox
            .mcp_servers
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(slugs, expected_slugs);
        let custom: Vec<&str> = provisioned
            .sandbox
            .custom_servers
            .iter()
            .map(|server| server.name.as_str())
            .collect();
        assert_eq!(custom, expected_custom);
    }
}

/// The token's origin is minted in: a managed sandbox's token says so, and
/// its stored hash is of the token as the sandbox presents it. Only the
/// sandboxed coder opens with a managed sandbox token.
#[tokio::test]
async fn sandbox_egress_token_carries_the_origin_it_was_minted_for() {
    use agent_egress::domain::model::{SessionOrigin, SessionToken};
    let provisioner = EgressProvisioner::new(
        Arc::new(FixedConnections(vec![])),
        Arc::new(FixedServers(vec![])),
        "https://egress.macro.com",
    );
    for origin in [SessionOrigin::ManagedSandbox, SessionOrigin::Other] {
        let provisioned = provisioner
            .provision(
                AgentSessionId::new(),
                &MacroUserIdStr::try_from_email("owner@example.com").expect("a valid user id"),
                &AgentMcpServers::OwnerConnections,
                origin,
            )
            .await
            .expect("provisioned");
        let token = SessionToken::new(provisioned.sandbox.session_token.clone());
        assert_eq!(token.origin(), origin);
        assert_eq!(token.hash(), provisioned.session_token_hash);
    }
    assert_eq!(
        crate::domain::model::AgentKind::SandboxedCoder.egress_token_origin(),
        SessionOrigin::ManagedSandbox
    );
    for kind in [
        crate::domain::model::AgentKind::Cursor,
        crate::domain::model::AgentKind::CodexCloud,
        crate::domain::model::AgentKind::InMemory,
        crate::domain::model::AgentKind::External,
    ] {
        assert_eq!(kind.egress_token_origin(), SessionOrigin::Other, "{kind:?}");
    }
}

fn remote_provisioner(managed: Option<&str>) -> EgressProvisioner<FixedConnections, FixedServers> {
    EgressProvisioner::new(
        Arc::new(FixedConnections(vec![])),
        Arc::new(FixedServers(vec![])),
        "http://agent-harness-service:8102",
    )
    .with_external_base_url(Some("http://localhost:28102".to_owned()))
    .with_managed_sandbox_base_url(managed.map(str::to_owned))
}

async fn provisioned(
    provisioner: &EgressProvisioner<FixedConnections, FixedServers>,
    origin: SessionOrigin,
) -> Result<ProvisionedEgress> {
    provisioner
        .provision(
            AgentSessionId::new(),
            &MacroUserIdStr::try_from_email("owner@example.com").expect("a valid user id"),
            &AgentMcpServers::OwnerConnections,
            origin,
        )
        .await
}

/// A sandbox the harness spawns off this network (agent37) dials the public
/// egress site; its model route and readiness clone derive from that same
/// address. Restoring its token gives the same address back.
#[tokio::test]
async fn a_remote_managed_sandbox_dials_the_public_egress_site() {
    let provisioner = remote_provisioner(Some("https://egress.example.com/"));
    let sandbox = provisioned(&provisioner, SessionOrigin::ManagedSandbox)
        .await
        .expect("provisioned")
        .sandbox;
    assert_eq!(sandbox.base_url, "https://egress.example.com");
    assert_eq!(
        sandbox.macro_mcp_url(),
        "https://egress.example.com/mcp-macro"
    );
    let environment: std::collections::BTreeMap<String, String> =
        sandbox.environment().into_iter().collect();
    assert_eq!(
        environment.get("MACRO_EGRESS_URL").map(String::as_str),
        Some("https://egress.example.com")
    );
    // Its one secret is its own session token, nothing of the deployment's.
    assert_eq!(
        environment.get("MACRO_SESSION_TOKEN"),
        Some(&sandbox.session_token)
    );
    assert!(
        SessionToken::new(sandbox.session_token.clone()).origin() == SessionOrigin::ManagedSandbox
    );
    let restored = provisioner
        .restore(
            &MacroUserIdStr::try_from_email("owner@example.com").expect("a valid user id"),
            sandbox.session_token.clone(),
            &AgentMcpServers::OwnerConnections,
        )
        .await
        .expect("restored");
    assert_eq!(restored.base_url, sandbox.base_url);
}

/// In-process agents and external runtimes keep the in-network address, and
/// with no remote address configured (local Docker) a managed sandbox does
/// too. Restore agrees with provision in each case.
#[tokio::test]
async fn other_tokens_and_local_sandboxes_keep_the_in_network_address() {
    for (provisioner, origin) in [
        (
            remote_provisioner(Some("https://egress.example.com")),
            SessionOrigin::Other,
        ),
        (remote_provisioner(None), SessionOrigin::ManagedSandbox),
        (remote_provisioner(None), SessionOrigin::Other),
    ] {
        let sandbox = provisioned(&provisioner, origin)
            .await
            .expect("provisioned")
            .sandbox;
        assert_eq!(
            sandbox.base_url, "http://agent-harness-service:8102",
            "{origin:?}"
        );
        let restored = provisioner
            .restore(
                &MacroUserIdStr::try_from_email("owner@example.com").expect("a valid user id"),
                sandbox.session_token.clone(),
                &AgentMcpServers::OwnerConnections,
            )
            .await
            .expect("restored");
        assert_eq!(restored.base_url, sandbox.base_url, "{origin:?}");
    }
}

/// A remote sandbox is never given an http, schemeless or missing address:
/// its open fails with a plain reason, and other tokens are unaffected.
#[tokio::test]
async fn a_remote_sandbox_refuses_an_address_that_is_not_https() {
    for bad in [
        "http://egress.example.com",
        "egress.example.com",
        "",
        "https://",
    ] {
        let provisioner = remote_provisioner(Some(bad));
        let error = provisioned(&provisioner, SessionOrigin::ManagedSandbox)
            .await
            .expect_err("refused");
        assert!(matches!(error, HarnessError::Egress(_)), "{bad}: {error}");
        assert!(
            error.to_string().contains("EXTERNAL_EGRESS_BASE_URL"),
            "{bad}: {error}"
        );
        assert_eq!(
            provisioned(&provisioner, SessionOrigin::Other)
                .await
                .expect("other tokens keep working")
                .sandbox
                .base_url,
            "http://agent-harness-service:8102"
        );
    }
}

fn server_names(egress: &SandboxEgress) -> Vec<String> {
    egress
        .acp_servers()
        .into_iter()
        .map(|server| match server {
            agent_client_protocol::schema::v1::McpServer::Http(http) => http.name,
            other => panic!("every egress server is http transport, got {other:?}"),
        })
        .collect()
}

/// An owner with a connected GitHub, a custom server of their own, and a
/// server a teammate shared with them.
fn connected_provisioner(
    through_connections: bool,
) -> EgressProvisioner<FixedConnections, FixedServers> {
    EgressProvisioner::new(
        Arc::new(FixedConnections(vec![connection("github", true)])),
        Arc::new(FixedServers(vec![custom_server(
            "https://mcp.example.com/mcp",
            "Wiki",
            true,
        )])),
        "https://egress.macro.com",
    )
    .with_shared_servers(Arc::new(SharedWithOwner(vec![shared_server(
        "teammate@example.com",
        "https://crm.example.com/mcp",
        "Crm",
        false,
    )])))
    .with_managed_sandbox_apps_through_connections(through_connections)
}

/// A managed sandbox is handed Macro's three servers and the owner's custom
/// and shared servers, but no connected app: each app's full listing would go
/// into its prompt, and the connection tools its direct tools find reach the
/// apps instead. Restoring its token, as a refresh before every prompt does,
/// agrees.
#[tokio::test]
async fn a_managed_sandbox_keeps_its_custom_and_shared_servers_but_no_connected_apps() {
    let provisioner = connected_provisioner(true);
    let sandbox = provisioned(&provisioner, SessionOrigin::ManagedSandbox)
        .await
        .expect("provisioned")
        .sandbox;
    let names = server_names(&sandbox);
    assert_eq!(names[..4], ["macro", "macro_internal", "macro-preview", "Wiki"]);
    assert_eq!(names.len(), 5, "{names:?}");
    assert!(names[4].starts_with("shared_Crm_"), "{names:?}");
    assert!(!names.contains(&"github".to_owned()));
    let entries: Vec<(String, String)> = sandbox.server_entries().collect();
    assert!(
        entries
            .iter()
            .any(|(name, url)| name == "Wiki" && url.contains("/mcp-custom/"))
    );
    assert!(
        entries
            .iter()
            .any(|(name, url)| name.starts_with("shared_Crm_") && url.contains("/mcp-shared/"))
    );

    let restored = provisioner
        .restore(
            &MacroUserIdStr::try_from_email("owner@example.com").expect("a valid user id"),
            sandbox.session_token.clone(),
            &AgentMcpServers::OwnerConnections,
        )
        .await
        .expect("restored");
    assert_eq!(server_names(&restored), server_names(&sandbox));
}

/// Every other token keeps its connected apps, and so does a managed
/// sandbox whose `macro` server is not direct.
#[tokio::test]
async fn other_sessions_keep_their_connected_apps() {
    for (through_code, origin) in [
        (true, SessionOrigin::Other),
        (false, SessionOrigin::ManagedSandbox),
        (false, SessionOrigin::Other),
    ] {
        let sandbox = provisioned(&connected_provisioner(through_code), origin)
            .await
            .expect("provisioned")
            .sandbox;
        let names = server_names(&sandbox);
        assert_eq!(names.len(), 6, "{origin:?} {through_code}: {names:?}");
        assert!(names.contains(&"github".to_owned()), "{origin:?}");
        assert!(names.contains(&"Wiki".to_owned()), "{origin:?}");
    }
}

/// The share gate as the provisioner uses it: it only lists.
struct SharedWithOwner(Vec<mcp_client::domain::models::SharedServer>);

#[async_trait::async_trait]
impl mcp_client::domain::service::sharing::ServerShareGate for SharedWithOwner {
    async fn shared_with(
        &self,
        _grantee: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Vec<mcp_client::domain::models::SharedServer>> {
        Ok(self.0.clone())
    }

    async fn authorize(
        &self,
        _request: mcp_client::domain::service::sharing::ServerUse<'_>,
    ) -> Result<
        mcp_client::domain::service::sharing::UseGrant,
        mcp_client::domain::service::sharing::UseRefusal,
    > {
        unreachable!("provisioning never authorizes a call")
    }

    async fn finish(&self, _id: uuid::Uuid, _outcome: mcp_client::domain::models::UseOutcome) {
        unreachable!("provisioning never finishes a call")
    }

    async fn record(&self, _record: mcp_client::domain::models::ServerShareUse) {
        unreachable!("provisioning never records a call")
    }
}

fn shared_server(
    owner: &str,
    url: &str,
    name: &str,
    hidden: bool,
) -> mcp_client::domain::models::SharedServer {
    mcp_client::domain::models::SharedServer {
        share_id: uuid::Uuid::now_v7(),
        server: McpServerRecord {
            user_id: MacroUserIdStr::try_from_email(owner).expect("a valid user id"),
            ..custom_server(url, name, true)
        },
        mode: mcp_client::domain::models::ShareMode::ReadOnly,
        hidden,
    }
}

/// A server a teammate shared is advertised on the shared route, under a
/// name that says it is shared, beside the owner's own server at the same
/// URL and never in its place. One the owner hid is left out, and so is
/// every shared server when the agent's author chose the list.
#[tokio::test]
async fn servers_shared_with_the_owner_are_advertised_on_the_shared_route() {
    let url = "https://wiki.example.com/mcp?key=in-the-url";
    let provisioner = EgressProvisioner::new(
        Arc::new(FixedConnections(Vec::new())),
        Arc::new(FixedServers(vec![custom_server(url, "Wiki", true)])),
        "https://egress.macro.com",
    )
    .with_shared_servers(Arc::new(SharedWithOwner(vec![
        shared_server("teammate@example.com", url, "Wiki", false),
        shared_server(
            "teammate@example.com",
            "https://hidden.example.com/mcp",
            "Hidden",
            true,
        ),
    ])));
    let owner = MacroUserIdStr::try_from_email("owner@example.com").expect("a valid user id");

    let provisioned = provisioner
        .provision(
            AgentSessionId::new(),
            &owner,
            &AgentMcpServers::OwnerConnections,
            SessionOrigin::Other,
        )
        .await
        .expect("provisioned");
    let custom = &provisioned.sandbox.custom_servers;
    assert_eq!(custom.len(), 2, "{custom:?}");
    assert_eq!(custom[0], listing(url, "Wiki"));
    assert!(custom[1].shared);
    assert!(
        custom[1].name.starts_with("shared_Wiki_"),
        "{}",
        custom[1].name
    );
    assert_ne!(custom[1].key, custom[0].key);

    let entries: Vec<(String, String)> = provisioned.sandbox.server_entries().collect();
    let own = entries
        .iter()
        .find(|(name, _)| name == "Wiki")
        .expect("own");
    assert!(own.1.contains("/mcp-custom/"), "{}", own.1);
    let shared = entries
        .iter()
        .find(|(name, _)| name.starts_with("shared_Wiki_"))
        .expect("shared");
    assert!(shared.1.contains("/mcp-shared/"), "{}", shared.1);
    // Nothing the sandbox is told carries the server's address.
    for (name, address) in &entries {
        assert!(!name.contains("in-the-url") && !address.contains("in-the-url"));
        assert!(!address.contains("wiki.example.com"));
    }

    let chosen = provisioner
        .provision(
            AgentSessionId::new(),
            &owner,
            &selected(&["linear"]),
            SessionOrigin::Other,
        )
        .await
        .expect("provisioned");
    assert!(chosen.sandbox.custom_servers.is_empty());
}
