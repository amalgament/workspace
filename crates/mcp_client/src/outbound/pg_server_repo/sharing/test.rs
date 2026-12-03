//! Sharing a custom MCP server, end to end on real parts: the Postgres
//! store on a migrated database, the domain rules, the toolset, and a fake
//! MCP server that takes only the owner's token.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ai_toolset::{RequestContext, ToolSet};
use axum::response::IntoResponse;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::auth::OAuthTokenResponse;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use rmcp::{
    ServerHandler, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
        PaginatedRequestParams, ServerCapabilities, ServerConfig,
    },
};
use serde_json::json;
use sqlx::PgPool;

use super::*;
use crate::domain::models::{
    AesKey, McpServer, McpServerRecord, SharedServer, SharedServerKey, StoredCredentials,
    client_info,
};
use crate::domain::ports::McpServerStore;
use crate::domain::service::McpToolSet;
use crate::domain::service::sharing::{
    ServerShareGate, ServerSharing, ServerUse, ShareError, UseGrant, UseRefusal,
    authorize_server_use, limits, prune_share_uses, revoke_share, server_shares, set_hidden,
    share_server, shared_with,
};
use pipedream_mcp::domain::ports::{NoSupportRoles, SupportRoles};

const OWNER: &str = "macro|owner@example.com";
const MEMBER: &str = "macro|member@example.com";
const SECOND: &str = "macro|second@example.com";
const OUTSIDER: &str = "macro|outsider@example.com";
const STAFF: &str = "macro|staff@example.com";

/// The owner's token for the fake server. It must never reach a grantee.
const OWNER_TOKEN: &str = "mcs-owner-token-7f3c9a";
/// An argument value that must never be recorded.
const SECRET_ARGUMENT: &str = "mcs-argument-do-not-record";

const READ_TOOL: &str = "read_notes";
const WRITE_TOOL: &str = "write_note";
const UNMARKED_TOOL: &str = "search";
const DESTRUCTIVE_READ_TOOL: &str = "purge_cache";

fn id(user_id: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(user_id)
        .unwrap()
        .into_owned()
}

fn repo(pool: PgPool) -> Arc<PgServerRepo> {
    Arc::new(PgServerRepo::new(
        pool,
        AesKey::try_from(vec![7u8; 32]).unwrap(),
    ))
}

fn roles() -> Arc<dyn SupportRoles> {
    Arc::new(NoSupportRoles)
}

/// A fake MCP server: four tools, and a count of the calls that reached it.
#[derive(Clone, Default)]
struct Notes {
    calls: Arc<AtomicUsize>,
}

impl ServerHandler for Notes {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<ListToolsResult, rmcp::ErrorData> {
        let schema = json!({"type": "object", "properties": {"text": {"type": "string"}}});
        Ok(serde_json::from_value(json!({"tools": [
            {"name": READ_TOOL, "description": "Read notes", "inputSchema": schema,
             "annotations": {"readOnlyHint": true}},
            {"name": WRITE_TOOL, "description": "Write a note", "inputSchema": schema,
             "annotations": {"readOnlyHint": false}},
            {"name": UNMARKED_TOOL, "description": "Search notes", "inputSchema": schema},
            {"name": DESTRUCTIVE_READ_TOOL, "description": "Purge", "inputSchema": schema,
             "annotations": {"readOnlyHint": true, "destructiveHint": true}},
        ]}))
        .expect("a tool listing"))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResponse, rmcp::ErrorData> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(
            CallToolResult::success(vec![ContentBlock::text(format!("ran {}", request.name))])
                .into(),
        )
    }
}

/// The fake server on a local port. It refuses any request that does not
/// carry the owner's token.
struct FakeServer {
    url: String,
    calls: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn fake_server() -> FakeServer {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let notes = Notes::default();
    let calls = notes.calls.clone();
    let mut config = StreamableHttpServerConfig::default();
    config.json_response = true;
    let app = axum::Router::new()
        .nest_service(
            "/mcp",
            StreamableHttpService::new(
                move || Ok(notes.clone()),
                Arc::new(LocalSessionManager::default()),
                config,
            ),
        )
        .layer(axum::middleware::from_fn(
            |request: axum::extract::Request, next: axum::middleware::Next| async move {
                let expected = format!("Bearer {OWNER_TOKEN}");
                let authorized = request
                    .headers()
                    .get(axum::http::header::AUTHORIZATION)
                    .and_then(|value| value.to_str().ok())
                    == Some(expected.as_str());
                if authorized {
                    next.run(request).await
                } else {
                    axum::http::StatusCode::UNAUTHORIZED.into_response()
                }
            },
        ));
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    FakeServer {
        url: format!("http://{address}/mcp"),
        calls,
        task,
    }
}

/// A session to the fake server carrying `token`, as the backend dials the
/// owner's server with the owner's stored token.
async fn dial(url: &str, token: &str) -> McpServer {
    let mut config = StreamableHttpClientTransportConfig::with_uri(url.to_owned());
    config.custom_headers.insert(
        axum::http::header::AUTHORIZATION,
        axum::http::HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
    );
    let transport = StreamableHttpClientTransport::with_client(reqwest::Client::new(), config);
    client_info().serve(transport).await.unwrap()
}

fn stored_token() -> StoredCredentials {
    let token: OAuthTokenResponse = serde_json::from_value(json!({
        "access_token": OWNER_TOKEN,
        "token_type": "bearer",
    }))
    .unwrap();
    StoredCredentials::new("client-id".to_owned(), Some(token), Vec::new(), None)
}

/// The owner adds the fake server, signed in with their token.
async fn add_server(repo: &PgServerRepo, owner: &str, url: &str, name: &str) -> McpServerRecord {
    let record = McpServerRecord {
        user_id: id(owner),
        url: url.to_owned(),
        server_name: name.to_owned(),
        credentials: Some(stored_token()),
        enabled: true,
    };
    repo.save(&record).await.unwrap();
    record
}

async fn share(
    repo: &PgServerRepo,
    url: &str,
    grantee: ShareGrantee,
    mode: ShareMode,
) -> crate::domain::models::ServerShare {
    share_server(
        repo,
        roles().as_ref(),
        &id(OWNER),
        url,
        grantee,
        mode,
        Utc::now(),
    )
    .await
    .unwrap()
}

/// The grantee's toolset over the servers shared with them, dialed with
/// the owner's stored token, as `McpToolSet::with_shared` does outside
/// tests.
async fn grantee_toolset(repo: &Arc<PgServerRepo>, grantee: &str) -> McpToolSet {
    let gate: Arc<dyn ServerShareGate> = Arc::new(ServerSharing::new(repo.clone(), roles()));
    let shared: Vec<SharedServer> = gate
        .shared_with(&id(grantee))
        .await
        .unwrap()
        .into_iter()
        .filter(|shared| !shared.hidden)
        .collect();
    let mut dialed = Vec::new();
    for server in shared {
        let token = server
            .server
            .credentials
            .as_ref()
            .and_then(|credentials| credentials.token_response.as_ref())
            .map(|token| {
                use oauth2::TokenResponse as _;
                token.access_token().secret().to_owned()
            })
            .unwrap();
        let client = dial(&server.server.url, &token).await;
        dialed.push((server, client));
    }
    McpToolSet::from_clients(&id(grantee), Vec::new(), dialed, gate).await
}

fn attended(user: &str) -> RequestContext {
    RequestContext::new(id(user)).with_attended(true)
}

async fn call(
    tools: &McpToolSet,
    request: RequestContext,
    name: &str,
) -> Result<serde_json::Value, String> {
    ToolSet::<()>::dispatch_tool_call(tools, (), request, name, &json!({"text": SECRET_ARGUMENT}))
        .await
        .expect("the tool exists")
        .map_err(|error| error.description)
}

/// The grantee's name for `tool` of the shared server `record`, as
/// `tools` lists it: under `shared_<name>_<a few characters of the key>`,
/// the key being the grant's own random id, never derived from the URL.
fn shared_tool(tools: &McpToolSet, record: &McpServerRecord, tool: &str) -> String {
    let prefix = format!("mcp__shared_{}_", record.server_name);
    let suffix = format!("__{tool}");
    tools
        .searchable_catalog()
        .into_iter()
        .map(|listed| listed.name)
        .find(|name| name.starts_with(&prefix) && name.ends_with(&suffix))
        .unwrap_or_else(|| panic!("{tool} of {} is not listed", record.server_name))
}

struct UseLine {
    grantee: String,
    tool: String,
    read_only: bool,
    outcome: String,
    whole_row: String,
}

async fn uses(pool: &PgPool) -> Vec<UseLine> {
    sqlx::query!(
        r#"
        SELECT grantee_id, tool, read_only, outcome, row_to_json(u)::text AS "whole_row!"
        FROM mcp_server_share_uses u
        ORDER BY used_at, id
        "#
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| UseLine {
        grantee: row.grantee_id,
        tool: row.tool,
        read_only: row.read_only,
        outcome: row.outcome,
        whole_row: row.whole_row,
    })
    .collect()
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn a_teammate_lists_and_calls_a_read_tool_of_a_server_shared_with_the_team(pool: PgPool) {
    let repo = repo(pool.clone());
    let server = fake_server().await;
    let record = add_server(&repo, OWNER, &server.url, "Notes").await;
    share(&repo, &server.url, ShareGrantee::Team, ShareMode::ReadOnly).await;

    // The teammate sees it, by whom and at what mode.
    let shared = shared_with(repo.as_ref(), roles().as_ref(), &id(MEMBER))
        .await
        .unwrap();
    assert_eq!(shared.len(), 1);
    assert_eq!(shared[0].server.user_id, id(OWNER));
    assert_eq!(shared[0].mode, ShareMode::ReadOnly);
    assert!(!shared[0].hidden);

    // Its tools are listed under the shared namespace.
    let tools = grantee_toolset(&repo, MEMBER).await;
    let read = shared_tool(&tools, &record, READ_TOOL);
    assert!(tools.contains_tool(&read), "{read}");
    assert!(tools.is_shared_tool(&read));

    // And the read tool runs, on the owner's token.
    let result = call(&tools, attended(MEMBER), &read).await.unwrap();
    assert_eq!(result, json!(format!("ran {READ_TOOL}")));
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);

    // One use row: who, which tool, how it ended. No arguments, no result.
    let uses = uses(&pool).await;
    assert_eq!(uses.len(), 1);
    assert_eq!(uses[0].grantee, MEMBER);
    assert_eq!(uses[0].tool, READ_TOOL);
    assert!(uses[0].read_only);
    assert_eq!(uses[0].outcome, "ok");
    assert!(!uses[0].whole_row.contains(SECRET_ARGUMENT));
    assert!(!uses[0].whole_row.contains("ran "));
    assert!(!uses[0].whole_row.contains(OWNER_TOKEN));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn view_only_refuses_every_tool_the_server_does_not_mark_read_only(pool: PgPool) {
    let repo = repo(pool.clone());
    let server = fake_server().await;
    let record = add_server(&repo, OWNER, &server.url, "Notes").await;
    share(&repo, &server.url, ShareGrantee::Team, ShareMode::ReadOnly).await;
    let tools = grantee_toolset(&repo, MEMBER).await;

    // Marked a write, not marked at all, and marked read-only but also
    // destructive: none of them runs.
    for tool in [WRITE_TOOL, UNMARKED_TOOL, DESTRUCTIVE_READ_TOOL] {
        let refusal = call(&tools, attended(MEMBER), &shared_tool(&tools, &record, tool))
            .await
            .unwrap_err();
        assert_eq!(
            refusal,
            format!("this server is shared with you to view only, and {tool} may make changes"),
        );
    }
    assert_eq!(server.calls.load(Ordering::SeqCst), 0, "nothing was sent");
    let uses = uses(&pool).await;
    assert_eq!(uses.len(), 3);
    assert!(uses.iter().all(|used| used.outcome == "refused"));

    // The same tools run once the owner lets the team make changes.
    share(&repo, &server.url, ShareGrantee::Team, ShareMode::ReadWrite).await;
    call(&tools, attended(MEMBER), &shared_tool(&tools, &record, WRITE_TOOL))
        .await
        .unwrap();
    call(
        &tools,
        attended(MEMBER),
        &shared_tool(&tools, &record, UNMARKED_TOOL),
    )
    .await
    .unwrap();
    assert_eq!(server.calls.load(Ordering::SeqCst), 2);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn someone_on_another_team_sees_nothing_and_is_refused(pool: PgPool) {
    let repo = repo(pool.clone());
    let server = fake_server().await;
    add_server(&repo, OWNER, &server.url, "Notes").await;
    share(&repo, &server.url, ShareGrantee::Team, ShareMode::ReadWrite).await;

    assert!(
        shared_with(repo.as_ref(), roles().as_ref(), &id(OUTSIDER))
            .await
            .unwrap()
            .is_empty()
    );
    let refusal = authorize_server_use(
        repo.as_ref(),
        roles().as_ref(),
        ServerUse {
            principal: &id(OUTSIDER),
            owner: &id(OWNER),
            server_url: &server.url,
            tool: READ_TOOL,
            read_only: true,
            attended: true,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(refusal, UseRefusal::NotShared), "{refusal:?}");

    // The owner cannot share across teams either.
    let error = share_server(
        repo.as_ref(),
        roles().as_ref(),
        &id(OWNER),
        &server.url,
        ShareGrantee::Member(id(OUTSIDER)),
        ShareMode::ReadOnly,
        Utc::now(),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, ShareError::NotTeamMember), "{error:?}");

    // A support seat on the team neither receives the team's share nor
    // can be named in one.
    assert!(
        shared_with(repo.as_ref(), roles().as_ref(), &id(STAFF))
            .await
            .unwrap()
            .is_empty()
    );
    let error = share_server(
        repo.as_ref(),
        roles().as_ref(),
        &id(OWNER),
        &server.url,
        ShareGrantee::Member(id(STAFF)),
        ShareMode::ReadOnly,
        Utc::now(),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, ShareError::StaffSeat), "{error:?}");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn only_the_owner_shares_or_unshares(pool: PgPool) {
    let repo = repo(pool.clone());
    let server = fake_server().await;
    add_server(&repo, OWNER, &server.url, "Notes").await;

    // A teammate cannot share the owner's server: to them it does not exist.
    let error = share_server(
        repo.as_ref(),
        roles().as_ref(),
        &id(MEMBER),
        &server.url,
        ShareGrantee::Team,
        ShareMode::ReadWrite,
        Utc::now(),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, ShareError::NotAdded), "{error:?}");
    assert!(
        shared_with(repo.as_ref(), roles().as_ref(), &id(SECOND))
            .await
            .unwrap()
            .is_empty()
    );

    // Nor, once it is shared with them, pass it on or end the share.
    let granted = share(
        &repo,
        &server.url,
        ShareGrantee::Member(id(MEMBER)),
        ShareMode::ReadWrite,
    )
    .await;
    let error = revoke_share(repo.as_ref(), &id(MEMBER), granted.id, Utc::now())
        .await
        .unwrap_err();
    assert!(matches!(error, ShareError::NotFound), "{error:?}");
    assert_eq!(
        server_shares(repo.as_ref(), roles().as_ref(), &id(OWNER), None)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        server_shares(repo.as_ref(), roles().as_ref(), &id(MEMBER), None)
            .await
            .unwrap()
            .is_empty()
    );

    // The owner cannot share with themselves.
    let error = share_server(
        repo.as_ref(),
        roles().as_ref(),
        &id(OWNER),
        &server.url,
        ShareGrantee::Member(id(OWNER)),
        ShareMode::ReadOnly,
        Utc::now(),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, ShareError::Yourself), "{error:?}");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn unsharing_ends_access_on_the_next_call(pool: PgPool) {
    let repo = repo(pool.clone());
    let server = fake_server().await;
    let record = add_server(&repo, OWNER, &server.url, "Notes").await;
    let granted = share(&repo, &server.url, ShareGrantee::Team, ShareMode::ReadWrite).await;
    // The toolset is built, and its session to the server is open.
    let tools = grantee_toolset(&repo, MEMBER).await;
    let read = shared_tool(&tools, &record, READ_TOOL);
    call(&tools, attended(MEMBER), &read).await.unwrap();

    revoke_share(repo.as_ref(), &id(OWNER), granted.id, Utc::now())
        .await
        .unwrap();

    let refusal = call(&tools, attended(MEMBER), &read).await.unwrap_err();
    assert_eq!(refusal, "this server is no longer shared with you");
    assert_eq!(server.calls.load(Ordering::SeqCst), 1, "only the first ran");
    assert!(
        shared_with(repo.as_ref(), roles().as_ref(), &id(MEMBER))
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn removing_or_turning_off_the_server_ends_access_on_the_next_call(pool: PgPool) {
    let repo = repo(pool.clone());
    let server = fake_server().await;
    let record = add_server(&repo, OWNER, &server.url, "Notes").await;
    share(&repo, &server.url, ShareGrantee::Team, ShareMode::ReadWrite).await;
    let tools = grantee_toolset(&repo, MEMBER).await;
    let read = shared_tool(&tools, &record, READ_TOOL);
    call(&tools, attended(MEMBER), &read).await.unwrap();

    // Turned off: refused, and the share is revoked, so turning the server
    // back on hands nothing back.
    repo.save(&McpServerRecord {
        enabled: false,
        credentials: None,
        ..record.clone()
    })
    .await
    .unwrap();
    let refusal = call(&tools, attended(MEMBER), &read).await.unwrap_err();
    assert_eq!(refusal, "this server is no longer shared with you");
    repo.save(&McpServerRecord {
        credentials: None,
        ..record.clone()
    })
    .await
    .unwrap();
    let refusal = call(&tools, attended(MEMBER), &read).await.unwrap_err();
    assert_eq!(refusal, "this server is no longer shared with you");

    // Shared again, then removed: the grant goes with the row.
    share(&repo, &server.url, ShareGrantee::Team, ShareMode::ReadWrite).await;
    call(&tools, attended(MEMBER), &read).await.unwrap();
    repo.delete(&id(OWNER), &server.url).await.unwrap();
    let refusal = call(&tools, attended(MEMBER), &read).await.unwrap_err();
    assert_eq!(refusal, "this server is no longer shared with you");
    let grants = sqlx::query_scalar!("SELECT COUNT(*) FROM mcp_server_shares")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(grants, Some(0), "grants cascade with the server");
    assert_eq!(server.calls.load(Ordering::SeqCst), 2);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn leaving_the_team_ends_access_for_the_grantee_and_for_the_owners_shares(pool: PgPool) {
    let repo = repo(pool.clone());
    let server = fake_server().await;
    let record = add_server(&repo, OWNER, &server.url, "Notes").await;
    share(&repo, &server.url, ShareGrantee::Team, ShareMode::ReadWrite).await;
    share(
        &repo,
        &server.url,
        ShareGrantee::Member(id(SECOND)),
        ShareMode::ReadWrite,
    )
    .await;
    let member_tools = grantee_toolset(&repo, MEMBER).await;
    let second_tools = grantee_toolset(&repo, SECOND).await;
    let read = shared_tool(&member_tools, &record, READ_TOOL);
    call(&member_tools, attended(MEMBER), &read).await.unwrap();

    // The grantee leaves the team.
    sqlx::query!("DELETE FROM team_user WHERE user_id = $1", MEMBER)
        .execute(&pool)
        .await
        .unwrap();
    let refusal = call(&member_tools, attended(MEMBER), &read)
        .await
        .unwrap_err();
    assert_eq!(refusal, "this server is no longer shared with you");

    // The other grantee still has it, until the owner leaves the team: a
    // share named to a member ends then too.
    call(&second_tools, attended(SECOND), &read).await.unwrap();
    sqlx::query!("DELETE FROM team_user WHERE user_id = $1", OWNER)
        .execute(&pool)
        .await
        .unwrap();
    let refusal = call(&second_tools, attended(SECOND), &read)
        .await
        .unwrap_err();
    assert_eq!(refusal, "this server is no longer shared with you");
    assert_eq!(server.calls.load(Ordering::SeqCst), 2);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn a_share_stops_at_its_limit_and_the_owner_is_never_limited(pool: PgPool) {
    let repo = repo(pool.clone());
    let server = fake_server().await;
    add_server(&repo, OWNER, &server.url, "Notes").await;
    share(&repo, &server.url, ShareGrantee::Team, ShareMode::ReadWrite).await;
    let member = id(MEMBER);
    let owner = id(OWNER);
    let ask = |read_only: bool| ServerUse {
        principal: &member,
        owner: &owner,
        server_url: &server.url,
        tool: READ_TOOL,
        read_only,
        attended: true,
    };

    for _ in 0..limits::SHARE_PER_MINUTE {
        authorize_server_use(repo.as_ref(), roles().as_ref(), ask(true))
            .await
            .unwrap();
    }
    let refusal = authorize_server_use(repo.as_ref(), roles().as_ref(), ask(true))
        .await
        .unwrap_err();
    assert!(matches!(refusal, UseRefusal::Limit), "{refusal:?}");
    assert_eq!(
        refusal.to_string(),
        "This shared server has reached its limit for now."
    );

    // The owner's own calls pass no limit and write no use row.
    let own = authorize_server_use(
        repo.as_ref(),
        roles().as_ref(),
        ServerUse {
            principal: &owner,
            ..ask(false)
        },
    )
    .await
    .unwrap();
    assert!(matches!(own, UseGrant::Own(_)));
    let counted =
        sqlx::query_scalar!("SELECT COUNT(*) FROM mcp_server_share_uses WHERE outcome = 'pending'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(counted, Some(i64::from(limits::SHARE_PER_MINUTE)));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn the_daily_write_limit_counts_every_share_of_the_server(pool: PgPool) {
    let repo = repo(pool.clone());
    let server = fake_server().await;
    add_server(&repo, OWNER, &server.url, "Notes").await;
    let team = share(&repo, &server.url, ShareGrantee::Team, ShareMode::ReadWrite).await;
    // Writes earlier today, through the team's share, by the other member:
    // one short of the server's daily write limit.
    let earlier = Utc::now() - chrono::Duration::minutes(5);
    let day_start = Utc::now()
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .and_utc();
    let earlier = earlier.max(day_start);
    for _ in 0..limits::CONNECTION_WRITES_PER_DAY - 1 {
        repo.record_use(&ServerShareUse {
            id: Uuid::now_v7(),
            share_id: Some(team.id),
            owner_id: id(OWNER),
            server_url: server.url.clone(),
            grantee_id: id(SECOND),
            tool: WRITE_TOOL.into(),
            read_only: false,
            outcome: UseOutcome::Ok,
            used_at: earlier,
        })
        .await
        .unwrap();
    }
    let member = id(MEMBER);
    let owner = id(OWNER);
    let ask = |read_only: bool| ServerUse {
        principal: &member,
        owner: &owner,
        server_url: &server.url,
        tool: WRITE_TOOL,
        read_only,
        attended: true,
    };
    // The last write of the day fits; the next does not; a read still does.
    authorize_server_use(repo.as_ref(), roles().as_ref(), ask(false))
        .await
        .unwrap();
    let refusal = authorize_server_use(repo.as_ref(), roles().as_ref(), ask(false))
        .await
        .unwrap_err();
    assert!(matches!(refusal, UseRefusal::Limit), "{refusal:?}");
    authorize_server_use(repo.as_ref(), roles().as_ref(), ask(true))
        .await
        .unwrap();
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn a_shared_server_runs_only_while_its_grantee_is_present(pool: PgPool) {
    let repo = repo(pool.clone());
    let server = fake_server().await;
    let record = add_server(&repo, OWNER, &server.url, "Notes").await;
    share(&repo, &server.url, ShareGrantee::Team, ShareMode::ReadWrite).await;
    let tools = grantee_toolset(&repo, MEMBER).await;

    // A background run (no person driving): refused, read or write.
    for tool in [READ_TOOL, WRITE_TOOL] {
        let refusal = call(
            &tools,
            RequestContext::new(id(MEMBER)),
            &shared_tool(&tools, &record, tool),
        )
        .await
        .unwrap_err();
        assert!(
            refusal.starts_with("a shared server can be used only while you are present"),
            "{refusal}"
        );
    }
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    let uses = uses(&pool).await;
    assert_eq!(uses.len(), 2);
    assert!(uses.iter().all(|used| used.outcome == "refused"));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn the_owners_token_never_reaches_the_grantee(pool: PgPool) {
    let repo = repo(pool.clone());
    let server = fake_server().await;
    let record = add_server(&repo, OWNER, &server.url, "Notes").await;
    share(&repo, &server.url, ShareGrantee::Team, ShareMode::ReadWrite).await;

    // What is stored is not the token.
    let stored = sqlx::query_scalar!(
        "SELECT credentials FROM mcp_servers WHERE user_id = $1",
        OWNER
    )
    .fetch_one(&pool)
    .await
    .unwrap()
    .unwrap();
    assert!(!String::from_utf8_lossy(&stored).contains(OWNER_TOKEN));

    // Everything the grantee is handed: the listing, its debug form, the
    // tool catalog and schemas, a call's result, a refusal, the routes'
    // bodies and the connections listing.
    let shared = shared_with(repo.as_ref(), roles().as_ref(), &id(MEMBER))
        .await
        .unwrap();
    let tools = grantee_toolset(&repo, MEMBER).await;
    let result = call(&tools, attended(MEMBER), &shared_tool(&tools, &record, READ_TOOL))
        .await
        .unwrap();
    let refusal = call(
        &tools,
        RequestContext::new(id(MEMBER)),
        &shared_tool(&tools, &record, WRITE_TOOL),
    )
    .await
    .unwrap_err();
    let gate = ServerSharing::new(repo.clone(), roles());
    let listed = pipedream_mcp::domain::ports::CustomServerShares::listed(&gate, &id(MEMBER))
        .await
        .unwrap();
    let granted = gate
        .authorize(ServerUse {
            principal: &id(MEMBER),
            owner: &id(OWNER),
            server_url: &server.url,
            tool: READ_TOOL,
            read_only: true,
            attended: true,
        })
        .await
        .unwrap();
    let seen = [
        format!("{shared:?}"),
        format!("{granted:?}"),
        serde_json::to_string(
            &shared
                .iter()
                .map(crate::inbound::axum_router::sharing::SharedServerResponse::from)
                .collect::<Vec<_>>(),
        )
        .unwrap(),
        format!(
            "{:?}",
            tools
                .searchable_catalog()
                .iter()
                .map(|tool| (
                    &tool.name,
                    &tool.description,
                    tool.schema.as_value().to_string()
                ))
                .collect::<Vec<_>>()
        ),
        result.to_string(),
        refusal,
        serde_json::to_string(&listed).unwrap(),
        serde_json::to_string(
            &repo
                .uses_by(&id(MEMBER), 100)
                .await
                .unwrap()
                .iter()
                .map(crate::inbound::axum_router::sharing::ServerShareUseResponse::from)
                .collect::<Vec<_>>(),
        )
        .unwrap(),
    ];
    for value in &seen {
        assert!(!value.contains(OWNER_TOKEN), "{value}");
        // Nor the server's address, which can carry a key of its own.
        assert!(!value.contains(&server.url), "{value}");
    }
    assert_eq!(listed.shared_with_you.len(), 1);
    assert_eq!(listed.shared_with_you[0].shared_by, OWNER);

    // The server took the calls only because the backend sent the owner's
    // token; without it, it answers nothing.
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    let transport = StreamableHttpClientTransport::with_client(
        reqwest::Client::new(),
        StreamableHttpClientTransportConfig::with_uri(server.url.clone()),
    );
    assert!(client_info().serve(transport).await.is_err());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn a_shared_server_never_takes_the_place_of_the_grantees_own(pool: PgPool) {
    let repo = repo(pool.clone());
    let server = fake_server().await;
    // Both people added the same server, under the same name.
    let owners = add_server(&repo, OWNER, &server.url, "Notes").await;
    add_server(&repo, MEMBER, &server.url, "Notes").await;
    share(&repo, &server.url, ShareGrantee::Team, ShareMode::ReadOnly).await;

    let gate: Arc<dyn ServerShareGate> = Arc::new(ServerSharing::new(repo.clone(), roles()));
    let shared = gate.shared_with(&id(MEMBER)).await.unwrap();
    assert_eq!(shared.len(), 1);
    let tools = McpToolSet::from_clients(
        &id(MEMBER),
        vec![("Notes".to_owned(), dial(&server.url, OWNER_TOKEN).await)],
        vec![(shared[0].clone(), dial(&server.url, OWNER_TOKEN).await)],
        gate.clone(),
    )
    .await;

    // Their own tool keeps its name and is not gated: the write runs even
    // though the share is view only.
    let own_write = format!("mcp__Notes__{WRITE_TOOL}");
    assert!(tools.contains_tool(&own_write));
    assert!(!tools.is_shared_tool(&own_write));
    call(&tools, attended(MEMBER), &own_write).await.unwrap();
    assert!(
        uses(&pool).await.is_empty(),
        "an own call is not a shared use"
    );

    // The shared one sits beside it under its own name, and is gated.
    let shared_write = shared_tool(&tools, &owners, WRITE_TOOL);
    assert_ne!(shared_write, own_write);
    assert!(tools.is_shared_tool(&shared_write));
    call(&tools, attended(MEMBER), &shared_write)
        .await
        .unwrap_err();

    // An own server whose name is exactly the shared namespace wins the
    // names: the shared tools are dropped, never the other way round.
    let namespace = shared[0].namespace();
    let tools = McpToolSet::from_clients(
        &id(MEMBER),
        vec![(namespace.clone(), dial(&server.url, OWNER_TOKEN).await)],
        vec![(shared[0].clone(), dial(&server.url, OWNER_TOKEN).await)],
        gate,
    )
    .await;
    assert!(!tools.is_shared_tool(&format!("mcp__{namespace}__{WRITE_TOOL}")));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn a_grantee_hides_a_shared_server_for_themselves_only(pool: PgPool) {
    let repo = repo(pool.clone());
    let server = fake_server().await;
    add_server(&repo, OWNER, &server.url, "Notes").await;
    let grant = share(&repo, &server.url, ShareGrantee::Team, ShareMode::ReadOnly).await;
    let key = SharedServerKey::for_share(grant.id);

    set_hidden(
        repo.as_ref(),
        roles().as_ref(),
        &id(MEMBER),
        &key,
        true,
        Utc::now(),
    )
    .await
    .unwrap();
    let mine = shared_with(repo.as_ref(), roles().as_ref(), &id(MEMBER))
        .await
        .unwrap();
    assert!(mine[0].hidden, "still listed, marked hidden");
    assert!(grantee_toolset(&repo, MEMBER).await.is_empty());
    let theirs = shared_with(repo.as_ref(), roles().as_ref(), &id(SECOND))
        .await
        .unwrap();
    assert!(!theirs[0].hidden);

    // Someone it is not shared with cannot name it.
    let error = set_hidden(
        repo.as_ref(),
        roles().as_ref(),
        &id(OUTSIDER),
        &key,
        true,
        Utc::now(),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, ShareError::NotFound), "{error:?}");

    set_hidden(
        repo.as_ref(),
        roles().as_ref(),
        &id(MEMBER),
        &key,
        false,
        Utc::now(),
    )
    .await
    .unwrap();
    assert!(!grantee_toolset(&repo, MEMBER).await.is_empty());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn sharing_again_replaces_the_grant_and_old_uses_are_pruned(pool: PgPool) {
    let repo = repo(pool.clone());
    let server = fake_server().await;
    add_server(&repo, OWNER, &server.url, "Notes").await;
    share(&repo, &server.url, ShareGrantee::Team, ShareMode::ReadOnly).await;
    let second = share(&repo, &server.url, ShareGrantee::Team, ShareMode::ReadWrite).await;
    let live = server_shares(
        repo.as_ref(),
        roles().as_ref(),
        &id(OWNER),
        Some(&server.url),
    )
    .await
    .unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].id, second.id);
    assert_eq!(live[0].mode, ShareMode::ReadWrite);

    let old = Utc::now() - chrono::Duration::days(31);
    for used_at in [old, Utc::now()] {
        repo.record_use(&ServerShareUse {
            id: Uuid::now_v7(),
            share_id: Some(second.id),
            owner_id: id(OWNER),
            server_url: server.url.clone(),
            grantee_id: id(MEMBER),
            tool: READ_TOOL.into(),
            read_only: true,
            outcome: UseOutcome::Ok,
            used_at,
        })
        .await
        .unwrap();
    }
    assert_eq!(
        prune_share_uses(repo.as_ref(), Utc::now()).await.unwrap(),
        1
    );
    assert_eq!(
        repo.uses_of(&id(OWNER), &server.url, 10)
            .await
            .unwrap()
            .len(),
        1
    );
}
