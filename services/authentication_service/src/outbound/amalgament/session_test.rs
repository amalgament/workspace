//! The browser handoff's storage and the refresh-time recheck, against a
//! migrated MacroDB and a stand-in platform.

use super::*;
use crate::domain::amalgament::TeamBridge;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

const PLATFORM_USER: &str = "bbbbbbbb-2222-4222-8222-bbbbbbbbbbbb";
const PLATFORM_ORG: &str = "aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa";
const TEAM: &str = "cccccccc-3333-4333-8333-cccccccccccc";
const MACRO_USER: &str = "macro|bridged@bridged.invalid";
const EMAIL: &str = "bridged@bridged.invalid";

fn uuid(value: &str) -> Uuid {
    Uuid::parse_str(value).unwrap()
}

/// One linked Macro user on one linked team, as the onboarding operation leaves it.
async fn linked_fixture(pool: &PgPool) {
    let macro_user_uuid = uuid("ffffffff-6666-4666-8666-ffffffffffff");
    sqlx::query(
        "INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(macro_user_uuid)
    .bind(MACRO_USER)
    .bind(EMAIL)
    .bind("cus_session_fixture")
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(r#"INSERT INTO "User" (id, email, macro_user_id) VALUES ($1, $2, $3)"#)
        .bind(MACRO_USER)
        .bind(EMAIL)
        .bind(macro_user_uuid)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO team (id, name, owner_id) VALUES ($1, $2, $3)")
        .bind(uuid(TEAM))
        .bind("Operations")
        .bind(MACRO_USER)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO team_user (team_id, user_id, team_role) VALUES ($1, $2, 'member')")
        .bind(uuid(TEAM))
        .bind(MACRO_USER)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO amalgament_user_link (platform_user_id, macro_user_id) VALUES ($1, $2)",
    )
    .bind(uuid(PLATFORM_USER))
    .bind(MACRO_USER)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO amalgament_team_link (platform_org_id, macro_team_id) VALUES ($1, $2)",
    )
    .bind(uuid(PLATFORM_ORG))
    .bind(uuid(TEAM))
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_launch_code_redeems_once_and_only_with_its_state(pool: PgPool) {
    linked_fixture(&pool).await;
    let codes = PgLaunchCodes::new(pool.clone());
    let state = random_token();
    let code = codes
        .create(
            LaunchPurpose::Console,
            &state,
            MACRO_USER,
            uuid(PLATFORM_USER),
            uuid(PLATFORM_ORG),
        )
        .await
        .unwrap();

    // Another browser: a different state, or a malformed one.
    assert_eq!(
        codes
            .consume(LaunchPurpose::Console, &code, &random_token())
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        codes
            .consume(LaunchPurpose::Console, &code, "short")
            .await
            .unwrap(),
        None
    );
    // The browser that started the launch.
    let redeemed = codes
        .consume(LaunchPurpose::Console, &code, &state)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(redeemed.macro_user_id, MACRO_USER);
    assert_eq!(redeemed.platform_org_id, uuid(PLATFORM_ORG));
    // Never twice.
    assert_eq!(
        codes
            .consume(LaunchPurpose::Console, &code, &state)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        codes.email_of(MACRO_USER).await.unwrap().as_deref(),
        Some(EMAIL)
    );

    // Only hashes are stored.
    let stored: Vec<(String, String)> =
        sqlx::query_as("SELECT code_hash, state_hash FROM amalgament_launch_code")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(stored.len(), 1);
    assert!(stored.iter().all(|(c, s)| c != &code && s != &state));
}

/// The MCP hop (`api::amalgament::mcp_session` to the broker's redemption):
/// a code minted for one broker session redeems only for that session, once,
/// and never as a console launch.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_mcp_hop_code_redeems_only_for_its_broker_session(pool: PgPool) {
    linked_fixture(&pool).await;
    let codes = PgLaunchCodes::new(pool.clone());
    let session = Uuid::new_v4();
    let hop = crate::api::amalgament::mcp_hop_state(session);
    let code = codes
        .create(
            LaunchPurpose::Mcp,
            &hop,
            MACRO_USER,
            uuid(PLATFORM_USER),
            uuid(PLATFORM_ORG),
        )
        .await
        .unwrap();
    // Another broker session, or a console browser's launch state.
    let other = crate::api::amalgament::mcp_hop_state(Uuid::new_v4());
    assert_eq!(
        codes
            .consume(LaunchPurpose::Mcp, &code, &other)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        codes
            .consume(LaunchPurpose::Mcp, &code, &random_token())
            .await
            .unwrap(),
        None
    );
    let redeemed = codes
        .consume(LaunchPurpose::Mcp, &code, &hop)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(redeemed.macro_user_id, MACRO_USER);
    assert_eq!(
        codes
            .consume(LaunchPurpose::Mcp, &code, &hop)
            .await
            .unwrap(),
        None
    );
}

/// Console and MCP codes never redeem as each other, even with the right state.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_code_redeems_only_for_its_purpose(pool: PgPool) {
    linked_fixture(&pool).await;
    let codes = PgLaunchCodes::new(pool.clone());
    for (minted, other) in [
        (LaunchPurpose::Console, LaunchPurpose::Mcp),
        (LaunchPurpose::Mcp, LaunchPurpose::Console),
    ] {
        let state = random_token();
        let code = codes
            .create(
                minted,
                &state,
                MACRO_USER,
                uuid(PLATFORM_USER),
                uuid(PLATFORM_ORG),
            )
            .await
            .unwrap();
        assert_eq!(
            codes.consume(other, &code, &state).await.unwrap(),
            None,
            "{minted:?} as {other:?}"
        );
        // The refused attempt spent nothing: the right purpose still redeems.
        assert!(
            codes
                .consume(minted, &code, &state)
                .await
                .unwrap()
                .is_some()
        );
    }
    let purposes: Vec<String> =
        sqlx::query_scalar("SELECT purpose::text FROM amalgament_launch_code ORDER BY created_at")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(purposes, vec!["console", "mcp"]);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_expired_code_does_not_redeem(pool: PgPool) {
    linked_fixture(&pool).await;
    let codes = PgLaunchCodes::new(pool.clone());
    let state = random_token();
    let code = codes
        .create(
            LaunchPurpose::Console,
            &state,
            MACRO_USER,
            uuid(PLATFORM_USER),
            uuid(PLATFORM_ORG),
        )
        .await
        .unwrap();
    sqlx::query("UPDATE amalgament_launch_code SET expires_at = NOW() - INTERVAL '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        codes
            .consume(LaunchPurpose::Console, &code, &state)
            .await
            .unwrap(),
        None
    );
}

async fn platform_reporting(status: u16, role: &str) -> MockServer {
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/epochs"))
        .respond_with(
            ResponseTemplate::new(status)
                .set_body_json(serde_json::json!({ "epoch": 1, "role": role })),
        )
        .mount(&platform)
        .await;
    platform
}

async fn bridge_against(
    platform: &MockServer,
    pool: &PgPool,
) -> TeamBridge<HttpPlatformMemberVerifier, PgTeamMemberLinks> {
    let mut verifier =
        HttpPlatformMemberVerifier::new("https://platform.example", "x".repeat(32)).unwrap();
    verifier.origin = Url::parse(&platform.uri()).unwrap();
    TeamBridge::new(verifier, PgTeamMemberLinks::new(pool.clone()))
}

fn actor(id: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(id).unwrap().into_owned()
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn refresh_recheck_follows_the_platform_for_linked_users_only(pool: PgPool) {
    linked_fixture(&pool).await;

    let live = platform_reporting(200, "member").await;
    assert!(
        bridge_against(&live, &pool)
            .await
            .session_still_current(&actor(MACRO_USER))
            .await
            .unwrap()
    );

    // Removed or disabled on the platform.
    let removed = platform_reporting(404, "member").await;
    assert!(
        !bridge_against(&removed, &pool)
            .await
            .session_still_current(&actor(MACRO_USER))
            .await
            .unwrap()
    );

    // Promoted on the platform, not yet in Macro.
    let drifted = platform_reporting(200, "admin").await;
    assert!(
        !bridge_against(&drifted, &pool)
            .await
            .session_still_current(&actor(MACRO_USER))
            .await
            .unwrap()
    );

    // The platform is down: a linked user's session cannot be confirmed.
    let down = platform_reporting(503, "member").await;
    assert_eq!(
        bridge_against(&down, &pool)
            .await
            .session_still_current(&actor(MACRO_USER))
            .await
            .unwrap_err(),
        BridgeError::Unavailable
    );

    // An ordinary Macro user is outside the bridge and never asks the platform.
    assert!(
        bridge_against(&down, &pool)
            .await
            .session_still_current(&actor("macro|someone@else.invalid"))
            .await
            .unwrap()
    );

    // Linked, but removed from the Macro team: the session ends.
    sqlx::query("DELETE FROM team_user")
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        !bridge_against(&live, &pool)
            .await
            .session_still_current(&actor(MACRO_USER))
            .await
            .unwrap()
    );
}
