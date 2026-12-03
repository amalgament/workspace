use super::super::{ComposioClient, ComposioConfig, composio_user_id};
use crate::domain::models::{MacroUserIdStr, PipedreamConnection, ShareGrantee, ShareMode};
use crate::domain::ports::{ActionMetadata, ConnectedAppProxy, ConnectionStore, ProxyPurpose};
use crate::domain::service::sharing::{
    ConnectionUse, UseGrant, authorize_connection_use, share_connection,
};
use crate::outbound::api::McpUpstream;
use crate::outbound::pg_connection_repo::PgConnectionRepo;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::cowlike::CowLike;
use sqlx::PgPool;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const OWNER: &str = "macro|owner@example.com";
const GRANTEE: &str = "macro|other@example.com";

fn client(server: &MockServer) -> ComposioClient {
    ComposioClient::new(ComposioConfig {
        api_key: "test-api-key".to_owned(),
        api_url: server.uri(),
        callback_url: None,
    })
    .expect("client")
}

fn user(id: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(id).unwrap().into_owned()
}

async fn tool_with_tags(server: &MockServer, slug: &str, toolkit: &str, tags: &[&str]) {
    Mock::given(method("GET"))
        .and(path(format!("/tools/{slug}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "slug": slug,
            "toolkit": {"slug": toolkit, "name": toolkit},
            "tags": tags,
        })))
        .expect(1)
        .mount(server)
        .await;
}

#[tokio::test]
async fn a_tool_is_read_only_only_when_tagged_so_and_not_destructive() {
    let server = MockServer::start().await;
    tool_with_tags(
        &server,
        "GITHUB_LIST_REPOS",
        "github",
        &["readOnlyHint", "idempotentHint"],
    )
    .await;
    tool_with_tags(
        &server,
        "GITHUB_DELETE_REPO",
        "github",
        &["readOnlyHint", "destructiveHint"],
    )
    .await;
    tool_with_tags(&server, "GITHUB_CREATE_ISSUE", "github", &["important"]).await;
    tool_with_tags(
        &server,
        "HUBSPOT_LIST_CONTACTS",
        "hubspot",
        &["readOnlyHint"],
    )
    .await;
    let client = client(&server);

    assert_eq!(
        client
            .read_only("github", "GITHUB_LIST_REPOS")
            .await
            .unwrap(),
        Some(true)
    );
    // Cached: the listing mock expects one request.
    assert_eq!(
        client
            .read_only("github", "GITHUB_LIST_REPOS")
            .await
            .unwrap(),
        Some(true)
    );
    assert_eq!(
        client
            .read_only("github", "GITHUB_DELETE_REPO")
            .await
            .unwrap(),
        Some(false)
    );
    assert_eq!(
        client
            .read_only("github", "GITHUB_CREATE_ISSUE")
            .await
            .unwrap(),
        Some(false)
    );
    // Another toolkit's tool says nothing about this app.
    assert_eq!(
        client
            .read_only("github", "HUBSPOT_LIST_CONTACTS")
            .await
            .unwrap(),
        None
    );
    // Unknown to Composio, or not a slug at all.
    assert_eq!(
        client.read_only("github", "GITHUB_NOPE").await.unwrap(),
        None
    );
    assert_eq!(client.read_only("github", "../tools").await.unwrap(), None);
}

/// A grantee's call through a share is authorized by the domain and then
/// runs as the owner at Composio: the owner's opaque user id and account,
/// never the grantee's, on tool execution and on the MCP session alike.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("users", "other_user", "team"))
)]
async fn a_shared_call_runs_on_the_owners_composio_account(pool: PgPool) {
    let server = MockServer::start().await;
    let owner_id = composio_user_id(OWNER);
    tool_with_tags(&server, "GITHUB_LIST_REPOS", "github", &["readOnlyHint"]).await;
    Mock::given(method("POST"))
        .and(path("/tools/execute/GITHUB_LIST_REPOS"))
        .and(body_partial_json(serde_json::json!({
            "user_id": owner_id,
            "connected_account_id": "ca_owner",
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "successful": true, "data": {"repositories": []}, "error": null
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/tool_router/session"))
        .and(body_partial_json(serde_json::json!({
            "user_id": owner_id,
            "connected_accounts": {"github": ["ca_owner"]},
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "session_id": "trs_1",
            "mcp": {"url": "https://mcp.composio.test/trs_1"}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let client = client(&server);

    let repo = PgConnectionRepo::new(pool);
    repo.save(&PipedreamConnection {
        user_id: user(OWNER),
        app_slug: "github".into(),
        server_name: "GitHub".into(),
        account_id: "ca_owner".into(),
        enabled: true,
        provider: crate::domain::models::ConnectionProvider::Pipedream,
    })
    .await
    .unwrap();
    share_connection(
        &repo,
        &crate::domain::ports::NoSupportRoles,
        &user(OWNER),
        "github",
        ShareGrantee::Member(user(GRANTEE)),
        ShareMode::ReadOnly,
        chrono::Utc::now(),
    )
    .await
    .unwrap();

    let grant = authorize_connection_use(
        &repo,
        &client,
        &crate::domain::ports::NoSupportRoles,
        ConnectionUse {
            principal: &user(GRANTEE),
            owner: &user(OWNER),
            app_slug: "github",
            action: "GITHUB_LIST_REPOS",
        },
    )
    .await
    .unwrap();
    let UseGrant::Shared { shared, .. } = grant else {
        panic!("the grantee uses the owner's connection through the share");
    };
    let answer = client
        .execute_tool(
            &shared.connection,
            "GITHUB_LIST_REPOS",
            &serde_json::json!({}),
            ProxyPurpose::Other,
        )
        .await
        .unwrap();
    assert!(answer.successful);
    client.upstream(&shared.connection).await.unwrap();
    let grantee_id = composio_user_id(GRANTEE);
    for request in server.received_requests().await.unwrap() {
        let body = String::from_utf8_lossy(&request.body);
        assert!(
            !body.contains(&grantee_id),
            "the grantee's identity reached Composio"
        );
    }
}
