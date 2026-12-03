//! The sharing tools on the real store and a migrated database.

use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;

use super::*;
use crate::domain::models::AesKey;
use crate::domain::service::sharing::{server_shares, shared_with};
use crate::outbound::pg_server_repo::PgServerRepo;
use pipedream_mcp::domain::ports::NoSupportRoles;

const OWNER: &str = "macro|owner@example.com";
const MEMBER: &str = "macro|member@example.com";
const OUTSIDER: &str = "macro|outsider@example.com";
const URL: &str = "https://mcp.example.com/mcp";

fn id(user_id: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(user_id)
        .unwrap()
        .into_owned()
}

/// A session turn with nobody behind it.
struct Unattended;

#[async_trait]
impl SessionTurns for Unattended {
    async fn unattended(&self, _: &str) -> Result<bool, String> {
        Ok(true)
    }
}

/// A session turn a person prompted.
struct Attended;

#[async_trait]
impl SessionTurns for Attended {
    async fn unattended(&self, _: &str) -> Result<bool, String> {
        Ok(false)
    }
}

async fn context(
    pool: PgPool,
    turns: Arc<dyn SessionTurns>,
) -> (Arc<PgServerRepo>, McpServerSharingToolContext<PgServerRepo>) {
    let repo = Arc::new(PgServerRepo::new(
        pool,
        AesKey::try_from(vec![7u8; 32]).unwrap(),
    ));
    repo.save(&McpServerRecord {
        user_id: id(OWNER),
        url: URL.to_owned(),
        server_name: "Notes".to_owned(),
        credentials: None,
        enabled: true,
    })
    .await
    .unwrap();
    let context = McpServerSharingToolContext::wired(repo.clone(), Arc::new(NoSupportRoles), turns);
    (repo, context)
}

fn chat(user: &str) -> RequestContext {
    RequestContext::new(id(user)).with_attended(true)
}

fn share_tool(member: Option<&str>, mode: Option<ShareMode>) -> ShareMcpServer {
    ShareMcpServer {
        server: "notes".to_owned(),
        member: member.map(str::to_owned),
        mode,
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn the_owner_shares_by_name_view_only_unless_they_say_otherwise(pool: PgPool) {
    let (repo, context) = context(pool, Arc::new(NoSessionTurns)).await;
    let response = share_tool(None, None)
        .call(ServiceContext(context.clone()), chat(OWNER))
        .await
        .unwrap();
    assert_eq!(response.mode, ShareMode::ReadOnly);
    assert_eq!(response.shared_with, "team");
    assert_eq!(
        response.summary,
        "Shared Notes to view only. View only relies on what this server says about each tool."
    );
    let shared = shared_with(repo.as_ref(), &NoSupportRoles, &id(MEMBER))
        .await
        .unwrap();
    assert_eq!(shared.len(), 1);
    assert_eq!(shared[0].mode, ShareMode::ReadOnly);

    // One teammate, able to make changes.
    let response = share_tool(Some(MEMBER), Some(ShareMode::ReadWrite))
        .call(ServiceContext(context), chat(OWNER))
        .await
        .unwrap();
    assert_eq!(response.shared_with, MEMBER);
    assert_eq!(response.mode, ShareMode::ReadWrite);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn nobody_but_the_owner_can_share_or_unshare_with_the_tools(pool: PgPool) {
    let (repo, context) = context(pool, Arc::new(NoSessionTurns)).await;
    // A teammate naming the owner's server, by name or by URL.
    for server in ["Notes", URL] {
        let error = ShareMcpServer {
            server: server.to_owned(),
            member: None,
            mode: Some(ShareMode::ReadWrite),
        }
        .call(ServiceContext(context.clone()), chat(MEMBER))
        .await
        .unwrap_err();
        assert!(
            error
                .description
                .starts_with("You have no custom MCP server with that name or URL."),
            "{}",
            error.description
        );
    }
    // The owner cannot share outside their team.
    let error = share_tool(Some(OUTSIDER), None)
        .call(ServiceContext(context.clone()), chat(OWNER))
        .await
        .unwrap_err();
    assert_eq!(error.description, "that person is not on your team");

    // Shared by the owner; a teammate's unshare ends nothing.
    share_tool(None, None)
        .call(ServiceContext(context.clone()), chat(OWNER))
        .await
        .unwrap();
    let error = UnshareMcpServer {
        server: "Notes".to_owned(),
        member: None,
    }
    .call(ServiceContext(context.clone()), chat(MEMBER))
    .await
    .unwrap_err();
    assert!(
        error
            .description
            .starts_with("You have no custom MCP server"),
        "{}",
        error.description
    );
    assert_eq!(
        server_shares(repo.as_ref(), &NoSupportRoles, &id(OWNER), None)
            .await
            .unwrap()
            .len(),
        1
    );

    // The owner's does, at once.
    let response = UnshareMcpServer {
        server: "Notes".to_owned(),
        member: None,
    }
    .call(ServiceContext(context), chat(OWNER))
    .await
    .unwrap();
    assert_eq!(response.ended, 1);
    assert!(
        shared_with(repo.as_ref(), &NoSupportRoles, &id(MEMBER))
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn sharing_needs_a_person_present_and_unsharing_does_not(pool: PgPool) {
    let (repo, context) = context(pool.clone(), Arc::new(Unattended)).await;
    // Background chat work, and a session turn nobody prompted.
    for request in [
        RequestContext::new(id(OWNER)),
        RequestContext::new(id(OWNER))
            .with_attended(true)
            .with_session(Some("019a0000-0000-7000-8000-00000000aaaa".to_owned())),
    ] {
        let error = share_tool(None, None)
            .call(ServiceContext(context.clone()), request)
            .await
            .unwrap_err();
        assert!(
            error
                .description
                .starts_with("Sharing a server needs you present."),
            "{}",
            error.description
        );
    }
    assert!(
        shared_with(repo.as_ref(), &NoSupportRoles, &id(MEMBER))
            .await
            .unwrap()
            .is_empty()
    );

    // A session turn the owner prompted may share.
    let attended = McpServerSharingToolContext::wired(
        repo.clone(),
        Arc::new(NoSupportRoles),
        Arc::new(Attended),
    );
    share_tool(None, None)
        .call(
            ServiceContext(attended),
            RequestContext::new(id(OWNER))
                .with_session(Some("019a0000-0000-7000-8000-00000000aaaa".to_owned())),
        )
        .await
        .unwrap();

    // Ending a share takes access away, so it runs unattended too.
    let response = UnshareMcpServer {
        server: URL.to_owned(),
        member: None,
    }
    .call(ServiceContext(context), RequestContext::new(id(OWNER)))
    .await
    .unwrap();
    assert_eq!(response.ended, 1);
}

#[tokio::test]
async fn an_unwired_host_refuses_both_tools() {
    let context = McpServerSharingToolContext::<PgServerRepo>::unwired();
    let error = share_tool(None, None)
        .call(ServiceContext(context.clone()), chat(OWNER))
        .await
        .unwrap_err();
    assert_eq!(
        error.description,
        "Sharing MCP servers is not available here."
    );
    let error = UnshareMcpServer {
        server: "Notes".to_owned(),
        member: None,
    }
    .call(ServiceContext(context), chat(OWNER))
    .await
    .unwrap_err();
    assert_eq!(
        error.description,
        "Sharing MCP servers is not available here."
    );
}

#[test]
fn unsharing_is_marked_destructive_and_sharing_a_write() {
    assert!(
        <UnshareMcpServer as ToolAnnotated>::ANNOTATIONS
            .kind
            .destructive_hint()
    );
    assert!(
        !<ShareMcpServer as ToolAnnotated>::ANNOTATIONS
            .kind
            .read_only_hint()
    );
    assert!(
        !<ShareMcpServer as ToolAnnotated>::ANNOTATIONS
            .kind
            .destructive_hint()
    );
}

/// Security review (HIGH): on a host with no review card, ShareMcpServer only
/// answers the Settings page where the owner shares it themselves. Nothing
/// is shared, even with the owner present, and the answer carries no URL of
/// the server's.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("sharing"))
)]
async fn without_a_card_sharing_only_links_to_settings(pool: PgPool) {
    let (repo, context) = context(pool, Arc::new(Attended)).await;
    let context = context.with_app_origin("https://app.example.test/");
    let response = ShareMcpServerByLink(share_tool(Some(MEMBER), Some(ShareMode::ReadWrite)))
        .call(ServiceContext(context.clone()), chat(OWNER))
        .await
        .unwrap();
    assert!(!response.shared);
    assert_eq!(response.server_name, "Notes");
    assert_eq!(
        response.link,
        "https://app.example.test/app/settings/connections"
    );
    assert!(!response.summary.contains(URL), "{}", response.summary);
    assert!(
        shared_with(repo.as_ref(), &NoSupportRoles, &id(MEMBER))
            .await
            .unwrap()
            .is_empty(),
        "nothing was shared"
    );
    // Someone else's server is still not theirs to share.
    assert!(
        ShareMcpServerByLink(share_tool(None, None))
            .call(ServiceContext(context), chat(MEMBER))
            .await
            .is_err()
    );
}

/// The reviewing host registers ShareMcpServer as a user tool: calling it
/// answers pending review and shares nothing until the person approves.
#[test]
fn the_review_toolset_makes_sharing_a_user_tool() {
    let review = mcp_server_sharing_review_toolset::<PgServerRepo>();
    assert!(review.user_tools.contains_key("ShareMcpServer"));
    assert!(!review.user_tools.contains_key("UnshareMcpServer"));
    let link = mcp_server_sharing_link_toolset::<PgServerRepo>();
    assert!(link.tools.contains_key("ShareMcpServer"));
    assert!(link.user_tools.is_empty());
}
