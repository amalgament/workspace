use super::{
    ComposioClient, ComposioConfig, ComposioMail, composio_mail_user_id, composio_user_id,
};
use crate::domain::models::{ConnectStart, MacroUserIdStr, PipedreamConnection};
use crate::domain::ports::{
    ConnectedAppProxy, ConnectorCapabilities, ConnectorDirectory, PipedreamConnect,
    StartConnectionError,
};
use crate::outbound::api::McpUpstream;
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use macro_user_id::cowlike::CowLike;
use wiremock::matchers::{body_json, header, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "test-api-key";
const USER: &str = "macro|caller@example.com";

fn client(server: &MockServer) -> ComposioClient {
    ComposioClient::new(ComposioConfig {
        api_key: KEY.to_owned(),
        api_url: server.uri(),
        callback_url: Some("https://app.example.test/app/connect-complete.html".to_owned()),
    })
    .expect("client")
}

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(USER).unwrap().into_owned()
}

fn connection(account_id: &str) -> PipedreamConnection {
    PipedreamConnection {
        user_id: user(),
        app_slug: "notion".to_owned(),
        server_name: "Notion".to_owned(),
        account_id: account_id.to_owned(),
        enabled: true,
        provider: crate::domain::models::ConnectionProvider::Pipedream,
    }
}

fn toolkit(slug: &str, managed: &[&str], no_auth: bool) -> serde_json::Value {
    serde_json::json!({
        "slug": slug,
        "name": slug.to_uppercase(),
        "type": "native",
        "no_auth": no_auth,
        "auth_schemes": ["OAUTH2"],
        "composio_managed_auth_schemes": managed,
        "is_local_toolkit": false,
        "deprecated": {"toolkitId": "x"},
        "meta": {
            "description": format!("{slug} description"),
            "logo": format!("https://logos.composio.dev/{slug}.png"),
            "categories": [{"id": "productivity", "name": "Productivity"}],
            "tools_count": 12,
            "triggers_count": 0,
            "created_at": "2026-01-01",
            "updated_at": "2026-01-01",
            "version": "1"
        }
    })
}

/// A toolkit that connects only with a pasted token under `schemes`.
fn token_toolkit(slug: &str, schemes: &[&str], tools: u32) -> serde_json::Value {
    let mut toolkit = toolkit(slug, &[], false);
    toolkit["auth_schemes"] = serde_json::json!(schemes);
    toolkit["meta"]["tools_count"] = serde_json::json!(tools);
    toolkit
}

fn page(items: Vec<serde_json::Value>, next_cursor: Option<&str>) -> serde_json::Value {
    serde_json::json!({
        "items": items,
        "next_cursor": next_cursor,
        "total_pages": 1,
        "current_page": 1,
        "total_items": 1
    })
}

fn account(id: &str, status: &str, user_id: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "status": status,
        "user_id": user_id,
        "toolkit": {"slug": "notion"},
        "auth_config": {"id": "ac_1"},
        "created_at": "2026-11-05T12:00:00Z",
        "updated_at": "2026-11-05T12:00:00Z"
    })
}

#[test]
fn the_composio_user_id_is_opaque_and_stable() {
    let id = composio_user_id(USER);
    assert_eq!(id, composio_user_id(USER));
    assert_ne!(id, composio_user_id("macro|someone@example.com"));
    assert!(id.starts_with("macro-"), "{id}");
    assert!(!id.contains('@') && !id.contains("caller"), "{id}");
}

#[test]
fn a_users_mail_id_is_never_their_app_connections_id() {
    let mail = composio_mail_user_id(USER);
    assert_ne!(mail, composio_user_id(USER));
    assert_eq!(mail, composio_mail_user_id(USER));
    assert!(mail.starts_with("macro-") && !mail.contains('@'), "{mail}");
}

#[tokio::test]
async fn mail_proxies_its_accounts_under_the_mail_id() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/tools/execute/proxy"))
        .and(wiremock::matchers::body_partial_json(serde_json::json!({
            "connected_account_id": "ca_mail",
            "user_id": composio_mail_user_id(USER),
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {"emailAddress": "caller@example.com"},
            "status": 200,
            "headers": {}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let mail = ComposioMail(std::sync::Arc::new(client(&server)));

    let response = mail
        .proxy(
            &connection("ca_mail"),
            Method::GET,
            "https://gmail.googleapis.com/gmail/v1/users/me/profile",
            &HeaderMap::new(),
            None,
            None,
        )
        .await
        .expect("relayed");

    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(mail.external_user_id(&user()), composio_mail_user_id(USER));
}

#[tokio::test]
async fn the_catalog_lists_connectable_toolkits_by_popularity() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/toolkits"))
        .and(header("x-api-key", KEY))
        .and(query_param("sort_by", "usage"))
        .and(query_param("limit", "20"))
        .and(query_param("search", "no"))
        .and(query_param("cursor", "abc"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![
                toolkit("notion", &["OAUTH2"], false),
                toolkit("needsclient", &[], false),
                toolkit("noauth", &["OAUTH2"], true),
                token_toolkit("vercel", &["OAUTH2", "API_KEY"], 30),
                token_toolkit("bearer", &["BEARER_TOKEN"], 4),
                token_toolkit("notools", &["API_KEY"], 0),
            ],
            Some("next"),
        )))
        .expect(1)
        .mount(&server)
        .await;

    let page = client(&server)
        .search(&user(), Some("no"), Some("abc"), 20)
        .await
        .expect("page");

    let slugs: Vec<_> = page.entries.iter().map(|e| e.app_slug.as_str()).collect();
    assert_eq!(slugs, ["notion", "vercel", "bearer"]);
    let token: Vec<_> = page.entries.iter().map(|e| e.connects_with_token).collect();
    assert_eq!(token, [false, true, true]);
    let notion = &page.entries[0];
    assert_eq!(notion.display_name, "NOTION");
    assert_eq!(
        notion.icon_url.as_deref(),
        Some("https://logos.composio.dev/notion.png")
    );
    assert_eq!(notion.categories, ["Productivity"]);
    assert_eq!(page.next_cursor.as_deref(), Some("next"));
}

#[tokio::test]
async fn retrieve_answers_one_toolkit_or_none() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/toolkits/notion"))
        .and(header("x-api-key", KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(toolkit(
            "notion",
            &["OAUTH2"],
            false,
        )))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/toolkits/unknown"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;

    let client = client(&server);
    assert_eq!(
        client.retrieve(&user(), "notion").await.unwrap().map(|e| e.app_slug),
        Some("notion".to_owned())
    );
    assert!(
        !client
            .retrieve(&user(), "notion")
            .await
            .unwrap()
            .unwrap()
            .connects_with_token
    );
    assert!(client.retrieve(&user(), "unknown").await.unwrap().is_none());
    // Never requested: not a slug.
    assert!(client.retrieve(&user(), "../secrets").await.unwrap().is_none());
}

#[tokio::test]
async fn retrieve_offers_a_token_toolkit_named_by_its_auth_details() {
    let server = MockServer::start().await;
    let mut highlevel = toolkit("highlevel_mcp", &[], false);
    // The single-toolkit read names its schemes as auth config modes.
    highlevel
        .as_object_mut()
        .expect("object")
        .remove("auth_schemes");
    highlevel["auth_config_details"] = serde_json::json!([{
        "mode": "API_KEY",
        "name": "API Key",
        "fields": {"connected_account_initiation": {"required": [], "optional": []}}
    }]);
    Mock::given(method("GET"))
        .and(path("/toolkits/highlevel_mcp"))
        .respond_with(ResponseTemplate::new(200).set_body_json(highlevel))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/toolkits/needsclient"))
        .respond_with(ResponseTemplate::new(200).set_body_json(toolkit("needsclient", &[], false)))
        .mount(&server)
        .await;

    let client = client(&server);
    let entry = client
        .retrieve(&user(), "highlevel_mcp")
        .await
        .unwrap()
        .expect("offered");
    assert!(entry.connects_with_token);
    // OAuth that only our own client could run is still not offered.
    assert!(client.retrieve(&user(), "needsclient").await.unwrap().is_none());
}

#[tokio::test]
async fn starting_a_connection_creates_a_managed_auth_config_and_a_link() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/auth_configs"))
        .and(query_param("toolkit_slug", "notion"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(vec![], None)))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/auth_configs"))
        .and(header("x-api-key", KEY))
        .and(body_json(serde_json::json!({
            "toolkit": {"slug": "notion"},
            "auth_config": {"type": "use_composio_managed_auth"},
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "toolkit": {"slug": "notion"},
            "auth_config": {"id": "ac_new", "auth_scheme": "OAUTH2", "is_composio_managed": true}
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/connected_accounts/link"))
        .and(header("x-api-key", KEY))
        .and(body_json(serde_json::json!({
            "auth_config_id": "ac_new",
            "user_id": composio_user_id(USER),
            "callback_url": "https://app.example.test/app/connect-complete.html",
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "link_token": "lt_1",
            "redirect_url": "https://connect.composio.dev/link/lt_1",
            "expires_at": "2026-11-05T13:00:00Z",
            "connected_account_id": "ca_1"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server);
    let start = client
        .start_connection(&client.external_user_id(&user()), Some("notion"))
        .await
        .expect("started");
    match start {
        ConnectStart::Redirect {
            redirect_url,
            account_id,
        } => {
            assert_eq!(redirect_url, "https://connect.composio.dev/link/lt_1");
            assert_eq!(account_id, "ca_1");
        }
        ConnectStart::HostedUi(_) => panic!("Composio connects by redirect"),
    }
}

#[tokio::test]
async fn starting_a_connection_reuses_an_enabled_auth_config() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/auth_configs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![
                serde_json::json!({"id": "ac_off", "status": "DISABLED"}),
                serde_json::json!({"id": "ac_on", "status": "ENABLED"}),
            ],
            None,
        )))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/auth_configs"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/connected_accounts/link"))
        .and(wiremock::matchers::body_partial_json(
            serde_json::json!({"auth_config_id": "ac_on"}),
        ))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "link_token": "lt_2",
            "redirect_url": "https://connect.composio.dev/link/lt_2",
            "expires_at": "2026-11-05T13:00:00Z",
            "connected_account_id": "ca_2"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server);
    assert!(matches!(
        client.start_connection("macro-x", Some("notion")).await,
        Ok(ConnectStart::Redirect { .. })
    ));
}

#[tokio::test]
async fn starting_a_connection_needs_the_app() {
    let server = MockServer::start().await;
    let error = client(&server)
        .start_connection("macro-x", None)
        .await
        .expect_err("no app");
    assert!(
        matches!(error, StartConnectionError::AppRequired),
        "{error:?}"
    );
}

#[tokio::test]
async fn an_account_counts_only_once_active() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/connected_accounts"))
        .and(query_param("connected_account_ids", "ca_active"))
        .and(query_param("statuses", "ACTIVE"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![account("ca_active", "ACTIVE", &composio_user_id(USER))],
            None,
        )))
        .mount(&server)
        .await;
    // A server that ignores the status filter must not make a pending
    // account look complete.
    Mock::given(method("GET"))
        .and(path("/connected_accounts"))
        .and(query_param("connected_account_ids", "ca_pending"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![account("ca_pending", "INITIATED", &composio_user_id(USER))],
            None,
        )))
        .mount(&server)
        .await;

    let client = client(&server);
    let active = client
        .get_account("ca_active")
        .await
        .unwrap()
        .expect("active account");
    assert_eq!(active.app_slug, "notion");
    assert_eq!(
        active.external_user_id.as_deref(),
        Some(client.external_user_id(&user()).as_str())
    );
    assert!(client.get_account("ca_pending").await.unwrap().is_none());
}

#[tokio::test]
async fn listing_accounts_filters_by_user_and_toolkit() {
    let server = MockServer::start().await;
    let user_id = composio_user_id(USER);
    Mock::given(method("GET"))
        .and(path("/connected_accounts"))
        .and(query_param("user_ids", user_id.as_str()))
        .and(query_param("toolkit_slugs", "notion"))
        .and(query_param("statuses", "ACTIVE"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![
                account("ca_mine", "ACTIVE", &user_id),
                account("ca_theirs", "ACTIVE", "macro-someone-else"),
            ],
            None,
        )))
        .mount(&server)
        .await;

    let accounts = client(&server)
        .list_accounts(&user_id, "notion")
        .await
        .unwrap();
    let ids: Vec<_> = accounts.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, ["ca_mine"]);
    assert!(accounts[0].created_at.is_some());
}

#[tokio::test]
async fn disconnecting_deletes_the_account_and_tolerates_a_missing_one() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path("/connected_accounts/ca_1"))
        .and(header("x-api-key", KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/connected_accounts/ca_gone"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;

    let client = client(&server);
    client.delete_account("ca_1").await.expect("deleted");
    client
        .delete_account("ca_gone")
        .await
        .expect("already gone");
}

#[tokio::test]
async fn the_proxy_calls_the_app_through_the_connected_account() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/tools/execute/proxy"))
        .and(header("x-api-key", KEY))
        .and(body_json(serde_json::json!({
            "endpoint": "https://api.notion.com/v1/search",
            "method": "POST",
            "connected_account_id": "ca_1",
            "user_id": composio_user_id(USER),
            "parameters": [
                {"name": "notion-version", "value": "2022-06-28", "type": "header"}
            ],
            "body": {"query": "roadmap"},
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {"results": []},
            "status": 429,
            "headers": {"retry-after": "7"}
        })))
        .expect(1)
        .mount(&server)
        .await;

    let mut headers = HeaderMap::new();
    headers.insert("notion-version", HeaderValue::from_static("2022-06-28"));
    let response = client(&server)
        .proxy(
            &connection("ca_1"),
            Method::POST,
            "https://api.notion.com/v1/search",
            &headers,
            Some(&serde_json::json!({"query": "roadmap"})),
            None,
        )
        .await
        .expect("relayed");

    // The app's own status is a response, not an error.
    assert_eq!(response.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        response.retry_after(),
        Some(std::time::Duration::from_secs(7))
    );
    assert_eq!(response.body, r#"{"results":[]}"#);
}

#[derive(Default)]
struct Counted(std::sync::Mutex<Vec<provider_transport::ProxyUsage>>);

impl provider_transport::UsageRecorder for Counted {
    fn record(&self, usage: provider_transport::ProxyUsage) {
        self.0.lock().unwrap().push(usage);
    }
}

/// An import's read is counted as an import under the app's toolkit, so it
/// shows in proxy cost tracking; a call without a purpose is told by path.
#[tokio::test]
async fn a_counted_client_records_an_import_read_as_an_import() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/tools/execute/proxy"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {"results": []},
            "status": 200,
            "headers": {}
        })))
        .expect(2)
        .mount(&server)
        .await;
    let counted = std::sync::Arc::new(Counted::default());
    let client = client(&server).with_usage(counted.clone());

    for purpose in [Some(crate::domain::ports::ProxyPurpose::Import), None] {
        client
            .proxy(
                &connection("ca_1"),
                Method::GET,
                "https://api.notion.com/v1/users",
                &HeaderMap::new(),
                None,
                purpose,
            )
            .await
            .expect("relayed");
    }

    let usage = counted.0.lock().unwrap();
    let purposes: Vec<&str> = usage.iter().map(|usage| usage.purpose.as_str()).collect();
    assert_eq!(purposes, ["import", "other"]);
    assert!(
        usage
            .iter()
            .all(|usage| usage.toolkit == "notion" && !usage.failed)
    );
}

#[tokio::test]
async fn the_proxy_refuses_a_caller_supplied_authorization() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/tools/execute/proxy"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"data": null, "status": 200, "headers": {}})),
        )
        .expect(0)
        .mount(&server)
        .await;

    let mut headers = HeaderMap::new();
    headers.insert("authorization", HeaderValue::from_static("Bearer stolen"));
    let error = client(&server)
        .proxy(
            &connection("ca_1"),
            Method::GET,
            "https://api.notion.com/v1/users/me",
            &headers,
            None,
            None,
        )
        .await
        .expect_err("refused");
    assert!(error.to_string().contains("Authorization"), "{error}");
}

#[tokio::test]
async fn the_mcp_credential_is_a_direct_tools_session_for_the_account() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/tool_router/session"))
        .and(header("x-api-key", KEY))
        .and(body_json(serde_json::json!({
            "user_id": composio_user_id(USER),
            "toolkits": {"enable": ["notion"]},
            "connected_accounts": {"notion": ["ca_1"]},
            "manage_connections": {"enable": false},
            "workbench": {"enable": false},
            "search": {"enable": false},
            "preload": {"tools": "all"},
            "execute": {"enable_multi_execute": false},
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "session_id": "trs_1",
            "mcp": {"type": "http", "url": "https://backend.composio.dev/tool_router/trs_1/mcp"},
            "tool_router_tools": [],
            "config": {"user_id": composio_user_id(USER)},
            "config_version": 1
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server);
    let call = client.upstream(&connection("ca_1")).await.expect("call");
    assert_eq!(
        call.url.as_str(),
        "https://backend.composio.dev/tool_router/trs_1/mcp"
    );
    assert!(call.bearer_token.is_none());
    assert_eq!(
        call.headers.get("x-api-key").map(HeaderValue::as_bytes),
        Some(KEY.as_bytes())
    );
    assert!(call.headers.get("x-api-key").unwrap().is_sensitive());

    // One MCP conversation keeps one upstream: the session is reused.
    let again = client.upstream(&connection("ca_1")).await.expect("call");
    assert_eq!(again.url, call.url);
}

#[tokio::test]
async fn discovery_lists_the_toolkits_tools_without_an_account() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/tools"))
        .and(query_param("toolkit_slug", "notion"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![serde_json::json!({
                "slug": "NOTION_SEARCH",
                "name": "Search",
                "description": "Search pages"
            })],
            None,
        )))
        .mount(&server)
        .await;

    let tools = client(&server).tools(&user(), "notion").await.unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "NOTION_SEARCH");
    assert_eq!(tools[0].description, "Search pages");
}

#[tokio::test]
async fn an_api_error_keeps_the_status_and_drops_the_body() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500).set_body_string("echo of private-account-detail"))
        .mount(&server)
        .await;

    let error = client(&server)
        .retrieve(&user(), "notion")
        .await
        .err()
        .expect("a 500 is an error");

    let message = format!("{error:#}");
    assert!(message.contains("500"), "{message}");
    assert!(!message.contains("private-account-detail"), "{message}");
}

fn auth_config(id: &str, scheme: &str, managed: bool, status: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "name": id,
        "toolkit": {"slug": "outlook"},
        "auth_scheme": scheme,
        "is_composio_managed": managed,
        "status": status,
    })
}

async fn link_mock(server: &MockServer, auth_config_id: &str) {
    Mock::given(method("POST"))
        .and(path("/connected_accounts/link"))
        .and(body_json(serde_json::json!({
            "auth_config_id": auth_config_id,
            "user_id": composio_user_id(USER),
            "callback_url": "https://app.example.test/app/connect-complete.html",
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "link_token": "lt_1",
            "redirect_url": "https://connect.composio.dev/link/lt_1",
            "expires_at": "2026-11-05T13:00:00Z",
            "connected_account_id": "ca_1"
        })))
        .expect(1)
        .mount(server)
        .await;
}

async fn no_create(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/auth_configs"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(server)
        .await;
}

#[tokio::test]
async fn our_own_oauth_app_wins_over_the_managed_one() {
    let server = MockServer::start().await;
    // Managed listed first, a pasted-token config, then ours.
    Mock::given(method("GET"))
        .and(path("/auth_configs"))
        .and(query_param("toolkit_slug", "outlook"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![
                auth_config("ac_managed", "OAUTH2", true, "ENABLED"),
                auth_config("ac_token", "API_KEY", false, "ENABLED"),
                auth_config("ac_ours", "OAUTH2", false, "ENABLED"),
            ],
            None,
        )))
        .expect(1)
        .mount(&server)
        .await;
    no_create(&server).await;
    link_mock(&server, "ac_ours").await;

    let client = client(&server);
    client
        .start_connection(&client.external_user_id(&user()), Some("outlook"))
        .await
        .expect("started");
}

#[tokio::test]
async fn a_disabled_own_app_falls_back_to_the_managed_one() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/auth_configs"))
        .and(query_param("toolkit_slug", "outlook"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![
                auth_config("ac_ours", "OAUTH2", false, "DISABLED"),
                auth_config("ac_token", "BEARER_TOKEN", false, "ENABLED"),
                auth_config("ac_managed", "OAUTH2", true, "ENABLED"),
            ],
            None,
        )))
        .expect(1)
        .mount(&server)
        .await;
    no_create(&server).await;
    link_mock(&server, "ac_managed").await;

    let client = client(&server);
    client
        .start_connection(&client.external_user_id(&user()), Some("outlook"))
        .await
        .expect("started");
}

#[tokio::test]
async fn a_token_config_alone_is_not_a_link_flow() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/auth_configs"))
        .and(query_param("toolkit_slug", "outlook"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![auth_config("ac_token", "API_KEY", false, "ENABLED")],
            None,
        )))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/auth_configs"))
        .and(body_json(serde_json::json!({
            "toolkit": {"slug": "outlook"},
            "auth_config": {"type": "use_composio_managed_auth"},
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "toolkit": {"slug": "outlook"},
            "auth_config": {"id": "ac_new", "auth_scheme": "OAUTH2", "is_composio_managed": true}
        })))
        .expect(1)
        .mount(&server)
        .await;
    link_mock(&server, "ac_new").await;

    let client = client(&server);
    client
        .start_connection(&client.external_user_id(&user()), Some("outlook"))
        .await
        .expect("started");
}

async fn listing(server: &MockServer, configs: Vec<serde_json::Value>) {
    Mock::given(method("GET"))
        .and(path("/auth_configs"))
        .and(query_param("toolkit_slug", "outlook"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(configs, None)))
        .expect(1)
        .mount(server)
        .await;
}

async fn connect_outlook(server: &MockServer) {
    let client = client(server);
    client
        .start_connection(&client.external_user_id(&user()), Some("outlook"))
        .await
        .expect("started");
}

#[tokio::test]
async fn a_custom_config_wins_only_when_it_is_oauth() {
    let server = MockServer::start().await;
    // A pasted-token config under a scheme name we do not know, and one
    // whose scheme is not stated: neither is ours, so managed is used.
    let mut unnamed = auth_config("ac_unnamed", "OAUTH2", false, "ENABLED");
    unnamed.as_object_mut().unwrap().remove("auth_scheme");
    listing(
        &server,
        vec![
            auth_config("ac_new_token", "SOME_NEW_TOKEN", false, "ENABLED"),
            unnamed,
            auth_config("ac_managed", "OAUTH2", true, "ENABLED"),
        ],
    )
    .await;
    no_create(&server).await;
    link_mock(&server, "ac_managed").await;
    connect_outlook(&server).await;
}

#[tokio::test]
async fn two_own_apps_resolve_to_the_newest_whatever_the_order() {
    let server = MockServer::start().await;
    let mut older = auth_config("ac_older", "OAUTH2", false, "ENABLED");
    older["created_at"] = serde_json::json!("2026-11-01T10:00:00.000Z");
    let mut newer = auth_config("ac_newer", "OAUTH2", false, "ENABLED");
    newer["created_at"] = serde_json::json!("2026-11-10T10:00:00.000Z");
    listing(
        &server,
        vec![
            auth_config("ac_managed", "OAUTH2", true, "ENABLED"),
            newer,
            older,
        ],
    )
    .await;
    no_create(&server).await;
    link_mock(&server, "ac_newer").await;
    connect_outlook(&server).await;
}

#[tokio::test]
async fn an_own_app_on_a_later_page_is_found() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/auth_configs"))
        .and(query_param("toolkit_slug", "outlook"))
        .and(query_param_is_missing("cursor"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![auth_config("ac_managed", "OAUTH2", true, "ENABLED")],
            Some("c2"),
        )))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/auth_configs"))
        .and(query_param("toolkit_slug", "outlook"))
        .and(query_param("cursor", "c2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![auth_config("ac_ours", "OAUTH2", false, "ENABLED")],
            None,
        )))
        .expect(1)
        .mount(&server)
        .await;
    no_create(&server).await;
    link_mock(&server, "ac_ours").await;
    connect_outlook(&server).await;
}

/// Whether a toolkit can be connected is answered from reads alone: an
/// enabled auth config, or a toolkit whose sign-in Composio manages. Zapier
/// (no managed sign-in, no config of ours) and an unknown toolkit cannot,
/// and nothing is ever created to find out.
#[tokio::test]
async fn can_connect_reads_configs_and_the_toolkit_and_creates_nothing() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/auth_configs"))
        .and(query_param("toolkit_slug", "hubspot"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![serde_json::json!({"id": "ac_on", "status": "ENABLED"})],
            None,
        )))
        .mount(&server)
        .await;
    for slug in ["notion", "zapier", "shopify", "nosuchapp"] {
        Mock::given(method("GET"))
            .and(path("/auth_configs"))
            .and(query_param("toolkit_slug", slug))
            .respond_with(ResponseTemplate::new(200).set_body_json(page(
                // A disabled config does not make an app connectable.
                vec![serde_json::json!({"id": "ac_off", "status": "DISABLED"})],
                None,
            )))
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/toolkits/notion"))
        .respond_with(ResponseTemplate::new(200).set_body_json(toolkit(
            "notion",
            &["OAUTH2"],
            false,
        )))
        .mount(&server)
        .await;
    // Needs an OAuth client of our own: nothing Composio manages.
    Mock::given(method("GET"))
        .and(path("/toolkits/shopify"))
        .respond_with(ResponseTemplate::new(200).set_body_json(toolkit("shopify", &[], false)))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/toolkits/zapier"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/toolkits/nosuchapp"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;

    let client = client(&server);
    assert!(client.can_connect("hubspot").await.unwrap(), "has a config");
    assert!(client.can_connect("notion").await.unwrap(), "managed sign-in");
    assert!(!client.can_connect("zapier").await.unwrap());
    assert!(!client.can_connect("shopify").await.unwrap());
    assert!(!client.can_connect("nosuchapp").await.unwrap());
    // Never requested: not a slug.
    assert!(!client.can_connect("../secrets").await.unwrap());
}

/// An account of `toolkit` for the caller.
fn toolkit_account(id: &str, toolkit: &str) -> serde_json::Value {
    let mut account = account(id, "ACTIVE", &composio_user_id(USER));
    account["toolkit"] = serde_json::json!({ "slug": toolkit });
    account
}

/// A toolkit that connects only by DCR OAuth, as Granola's MCP server does.
fn dcr_toolkit(slug: &str) -> serde_json::Value {
    let mut toolkit = toolkit(slug, &[], false);
    toolkit["auth_schemes"] = serde_json::json!(["DCR_OAUTH"]);
    toolkit["toolkit_type"] = serde_json::json!("mcp");
    toolkit["auth_config_details"] = serde_json::json!([{
        "mode": "DCR_OAUTH",
        "name": "DCR",
        "fields": {
            "auth_config_creation": {"required": [], "optional": []},
            "connected_account_initiation": {"required": [], "optional": []}
        }
    }]);
    toolkit
}

#[test]
fn app_names_map_to_toolkits_and_back() {
    use super::{macro_slug, toolkit_slug};
    for (app, toolkit) in [
        ("slack_v2", "slack"),
        ("airtable_oauth", "airtable"),
        ("calendly_v2", "calendly"),
        ("google_calendar", "googlecalendar"),
        ("google_drive", "googledrive"),
        ("google_sheets", "googlesheets"),
        ("microsoft_onedrive", "one_drive"),
        ("xero_accounting_api", "xero"),
    ] {
        assert_eq!(toolkit_slug(app), toolkit);
        assert_eq!(macro_slug(toolkit), app);
        // A toolkit's own slug passes through unchanged.
        assert_eq!(toolkit_slug(toolkit), toolkit);
    }
    // Granola connects through its MCP server and is reported as that, so
    // meeting sync (which reads Granola's REST API) never takes it for its own.
    assert_eq!(toolkit_slug("granola"), "granola_mcp");
    assert_eq!(macro_slug("granola_mcp"), "granola_mcp");
    assert_eq!(toolkit_slug("notion"), "notion");
    assert_eq!(macro_slug("Notion"), "notion");
}

#[tokio::test]
async fn an_app_name_connects_its_toolkit() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/auth_configs"))
        .and(query_param("toolkit_slug", "googledrive"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![serde_json::json!({"id": "ac_drive", "auth_scheme": "OAUTH2", "is_composio_managed": true})],
            None,
        )))
        .expect(1)
        .mount(&server)
        .await;
    no_create(&server).await;
    link_mock(&server, "ac_drive").await;

    let client = client(&server);
    client
        .start_connection(&client.external_user_id(&user()), Some("google_drive"))
        .await
        .expect("started");
}

#[tokio::test]
async fn accounts_report_the_app_name_and_listing_matches_either_name() {
    let server = MockServer::start().await;
    let user_id = composio_user_id(USER);
    Mock::given(method("GET"))
        .and(path("/connected_accounts"))
        .and(query_param("connected_account_ids", "ca_drive"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(page(vec![toolkit_account("ca_drive", "googledrive")], None)),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/connected_accounts"))
        .and(query_param("toolkit_slugs", "googledrive"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(page(vec![toolkit_account("ca_drive", "googledrive")], None)),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/connected_accounts"))
        .and(query_param("toolkit_slugs", "granola_mcp"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![toolkit_account("ca_granola", "granola_mcp")],
            None,
        )))
        .mount(&server)
        .await;

    let client = client(&server);
    // A completed connection is stored under the name its readers use.
    let completed = client.get_account("ca_drive").await.unwrap().unwrap();
    assert_eq!(completed.app_slug, "google_drive");
    // Either name finds the account, reported under the name asked for, so a
    // row stored under Composio's slug before still lines up.
    for asked in ["google_drive", "googledrive"] {
        let accounts = client.list_accounts(&user_id, asked).await.unwrap();
        assert_eq!(accounts.len(), 1, "{asked}");
        assert_eq!(accounts[0].app_slug, asked);
    }
    // Granola's MCP account is always itself.
    let granola = client.list_accounts(&user_id, "granola").await.unwrap();
    assert_eq!(granola.len(), 1);
    assert_eq!(granola[0].app_slug, "granola_mcp");
}

#[tokio::test]
async fn a_connection_under_an_app_name_uses_its_toolkit() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/tool_router/session"))
        .and(body_json(serde_json::json!({
            "user_id": composio_user_id(USER),
            "toolkits": {"enable": ["slack"]},
            "connected_accounts": {"slack": ["ca_1"]},
            "manage_connections": {"enable": false},
            "workbench": {"enable": false},
            "search": {"enable": false},
            "preload": {"tools": "all"},
            "execute": {"enable_multi_execute": false},
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "session_id": "trs_1",
            "mcp": {"type": "http", "url": "https://backend.composio.dev/tool_router/trs_1/mcp"},
        })))
        .expect(1)
        .mount(&server)
        .await;

    let mut slack = connection("ca_1");
    slack.app_slug = "slack_v2".to_owned();
    client(&server).upstream(&slack).await.expect("call");
}

#[tokio::test]
async fn the_catalog_offers_dcr_toolkits_and_names_apps_as_macro_does() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/toolkits"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![
                dcr_toolkit("granola_mcp"),
                toolkit("googledrive", &["OAUTH2"], false),
                // Neither managed, DCR, nor a token: cannot connect here.
                toolkit("shopify", &[], false),
            ],
            None,
        )))
        .mount(&server)
        .await;

    let page = client(&server)
        .search(&user(), None, None, 20)
        .await
        .unwrap();
    let slugs: Vec<_> = page
        .entries
        .iter()
        .map(|entry| (entry.app_slug.as_str(), entry.connects_with_token))
        .collect();
    assert_eq!(slugs, [("granola_mcp", false), ("google_drive", false)]);
}

#[tokio::test]
async fn a_dcr_toolkit_connects_through_a_dcr_auth_config() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/auth_configs"))
        .and(query_param("toolkit_slug", "granola_mcp"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(vec![], None)))
        .expect(1)
        .mount(&server)
        .await;
    // Composio manages no auth for it.
    Mock::given(method("POST"))
        .and(path("/auth_configs"))
        .and(body_json(serde_json::json!({
            "toolkit": {"slug": "granola_mcp"},
            "auth_config": {"type": "use_composio_managed_auth"},
        })))
        .respond_with(ResponseTemplate::new(400))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/toolkits/granola_mcp"))
        .respond_with(ResponseTemplate::new(200).set_body_json(dcr_toolkit("granola_mcp")))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/auth_configs"))
        .and(body_json(serde_json::json!({
            "toolkit": {"slug": "granola_mcp"},
            "auth_config": {"type": "use_custom_auth", "authScheme": "DCR_OAUTH", "credentials": {}},
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "toolkit": {"slug": "granola_mcp"},
            "auth_config": {"id": "ac_dcr", "auth_scheme": "DCR_OAUTH", "is_composio_managed": false}
        })))
        .expect(1)
        .mount(&server)
        .await;
    link_mock(&server, "ac_dcr").await;

    let client = client(&server);
    // The Calls chip asks for Granola by its app name.
    client
        .start_connection(&client.external_user_id(&user()), Some("granola"))
        .await
        .expect("started");
}

#[tokio::test]
async fn a_dcr_auth_config_is_reused_once_it_exists() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/auth_configs"))
        .and(query_param("toolkit_slug", "granola_mcp"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![serde_json::json!({
                "id": "ac_dcr",
                "auth_scheme": "DCR_OAUTH",
                "is_composio_managed": false,
                "status": "ENABLED",
            })],
            None,
        )))
        .expect(1)
        .mount(&server)
        .await;
    no_create(&server).await;
    link_mock(&server, "ac_dcr").await;

    let client = client(&server);
    client
        .start_connection(&client.external_user_id(&user()), Some("granola_mcp"))
        .await
        .expect("started");
}

#[tokio::test]
async fn a_toolkit_that_cannot_connect_is_refused_without_a_dcr_config() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/auth_configs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(vec![], None)))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/auth_configs"))
        .respond_with(ResponseTemplate::new(400))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/toolkits/shopify"))
        .respond_with(ResponseTemplate::new(200).set_body_json(toolkit("shopify", &[], false)))
        .mount(&server)
        .await;

    let client = client(&server);
    let refused = client
        .start_connection(&client.external_user_id(&user()), Some("shopify"))
        .await;
    assert!(matches!(refused, Err(StartConnectionError::UnknownApp(app)) if app == "shopify"));
}
