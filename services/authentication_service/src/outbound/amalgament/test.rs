use super::*;
use crate::domain::amalgament::TeamBridge;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header, method, path},
};

#[test]
fn platform_origin_must_be_an_exact_https_origin() {
    for origin in [
        "http://platform.example",
        "https://platform.example/path",
        "https://user:password@platform.example",
        "https://platform.example?redirect=other",
    ] {
        assert!(HttpPlatformMemberVerifier::new(origin, "x".repeat(32)).is_err());
    }
    assert!(HttpPlatformMemberVerifier::new("https://platform.example/", "x".repeat(32)).is_ok());
}

#[tokio::test]
async fn an_mcp_refresh_names_its_client_and_a_session_does_not() {
    let platform = MockServer::start().await;
    let user = Uuid::parse_str("bbbbbbbb-2222-4222-8222-bbbbbbbbbbbb").unwrap();
    let org = Uuid::parse_str("aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa").unwrap();
    let client = Uuid::parse_str("cccccccc-3333-4333-8333-cccccccccccc").unwrap();
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/epochs"))
        .and(body_json(serde_json::json!({
            "orgId": org, "userId": user, "mcpClientId": client
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "epoch": 3, "role": "support"
        })))
        .expect(1)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/epochs"))
        .and(body_json(
            serde_json::json!({ "orgId": org, "userId": user }),
        ))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&platform)
        .await;
    let mut verifier =
        HttpPlatformMemberVerifier::new("https://platform.example", "x".repeat(32)).unwrap();
    verifier.origin = Url::parse(&platform.uri()).unwrap();
    let platform_user = PlatformUserId::new(user).unwrap();
    let platform_org = PlatformOrgId::new(org).unwrap();
    assert_eq!(
        verifier
            .current_role_for_mcp(platform_user, platform_org, client)
            .await
            .unwrap(),
        Some(PlatformRole::Support)
    );
    assert_eq!(
        verifier
            .current_role(platform_user, platform_org)
            .await
            .unwrap(),
        None
    );
    platform.verify().await;
}

#[tokio::test]
async fn epoch_redirect_does_not_forward_the_bridge_key() {
    let platform = MockServer::start().await;
    let target = MockServer::start().await;
    let user = Uuid::parse_str("bbbbbbbb-2222-4222-8222-bbbbbbbbbbbb").unwrap();
    let org = Uuid::parse_str("aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa").unwrap();
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/verify"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "userId": user, "orgId": org, "role": "member", "epoch": 1
        })))
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/epochs"))
        .respond_with(ResponseTemplate::new(302).insert_header("Location", target.uri()))
        .mount(&platform)
        .await;
    let mut verifier =
        HttpPlatformMemberVerifier::new("https://platform.example", "x".repeat(32)).unwrap();
    // The constructor pins HTTPS in production; replace only the test origin
    // with a local mock to exercise the configured redirect policy.
    verifier.origin = Url::parse(&platform.uri()).unwrap();
    assert!(matches!(
        verifier.verify_current("synthetic-assertion", org).await,
        Err(BridgeError::Unavailable)
    ));
    assert!(target.received_requests().await.unwrap().is_empty());
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn links_require_the_correct_team_and_live_membership(pool: PgPool) {
    let platform_user = Uuid::parse_str("bbbbbbbb-2222-4222-8222-bbbbbbbbbbbb").unwrap();
    let org_a = Uuid::parse_str("aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa").unwrap();
    let org_b = Uuid::parse_str("dddddddd-4444-4444-8444-dddddddddddd").unwrap();
    let team_a = Uuid::parse_str("cccccccc-3333-4333-8333-cccccccccccc").unwrap();
    let team_b = Uuid::parse_str("eeeeeeee-5555-4555-8555-eeeeeeeeeeee").unwrap();
    let macro_user = "macro|bridged@bridged.invalid";
    let macro_user_uuid = Uuid::parse_str("ffffffff-6666-4666-8666-ffffffffffff").unwrap();
    let other_owner = "macro|owner@bridged.invalid";
    let other_owner_uuid = Uuid::parse_str("99999999-7777-4777-8777-999999999999").unwrap();

    sqlx::query(
        "INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(macro_user_uuid)
    .bind(macro_user)
    .bind("bridged@bridged.invalid")
    .bind("cus_bridge_fixture")
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(r#"INSERT INTO "User" (id, email, macro_user_id) VALUES ($1, $2, $3)"#)
        .bind(macro_user)
        .bind("bridged@bridged.invalid")
        .bind(macro_user_uuid)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(other_owner_uuid)
    .bind(other_owner)
    .bind("owner@bridged.invalid")
    .bind("cus_bridge_fixture_owner")
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(r#"INSERT INTO "User" (id, email, macro_user_id) VALUES ($1, $2, $3)"#)
        .bind(other_owner)
        .bind("owner@bridged.invalid")
        .bind(other_owner_uuid)
        .execute(&pool)
        .await
        .unwrap();
    for (id, name, owner) in [(team_a, "A", macro_user), (team_b, "B", other_owner)] {
        sqlx::query("INSERT INTO team (id, name, owner_id) VALUES ($1, $2, $3)")
            .bind(id)
            .bind(name)
            .bind(owner)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO amalgament_user_link (platform_user_id, macro_user_id) VALUES ($1, $2)",
    )
    .bind(platform_user)
    .bind(macro_user)
    .execute(&pool)
    .await
    .unwrap();
    for (org, team) in [(org_a, team_a), (org_b, team_b)] {
        sqlx::query(
            "INSERT INTO amalgament_team_link (platform_org_id, macro_team_id) VALUES ($1, $2)",
        )
        .bind(org)
        .bind(team)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query("INSERT INTO team_user (team_id, user_id, team_role) VALUES ($1, $2, 'member')")
        .bind(team_a)
        .bind(macro_user)
        .execute(&pool)
        .await
        .unwrap();

    let links = PgTeamMemberLinks::new(pool.clone());
    let user = PlatformUserId::new(platform_user).unwrap();
    let a = links
        .linked_member(user, PlatformOrgId::new(org_a).unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a.team_id, team_a);
    assert_eq!(a.team_name, "A");
    assert_eq!(a.role, PlatformRole::Member);

    // Exercise the real HTTP adapter and the migrated link query together.
    // Wiremock stands in for the platform; its cryptographic and JTI checks
    // have separate tests in the platform repository.
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/verify"))
        .and(header("x-amalgament-bridge-key", "x".repeat(32).as_str()))
        .and(body_json(serde_json::json!({
            "token": "synthetic-assertion", "product": "macro", "orgId": org_a
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "userId": platform_user, "orgId": org_a, "role": "member", "epoch": 7
        })))
        .expect(1)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/epochs"))
        .and(header("x-amalgament-bridge-key", "x".repeat(32).as_str()))
        .and(body_json(serde_json::json!({
            "orgId": org_a, "userId": platform_user
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "epoch": 7, "role": "member"
        })))
        .expect(1)
        .mount(&platform)
        .await;
    let mut verifier =
        HttpPlatformMemberVerifier::new("https://platform.example", "x".repeat(32)).unwrap();
    verifier.origin = Url::parse(&platform.uri()).unwrap();
    let bridge = TeamBridge::new(verifier, PgTeamMemberLinks::new(pool.clone()));
    let summary = bridge
        .resolve_team("synthetic-assertion", org_a, team_a)
        .await
        .unwrap();
    assert_eq!(summary.id, team_a);
    assert_eq!(summary.name, "A");
    platform.verify().await;

    // A stale epoch must fail before the existing Macro team link can turn
    // the assertion into an actor, even while membership still exists.
    platform.reset().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/verify"))
        .and(body_json(serde_json::json!({
            "token": "stale-assertion", "product": "macro", "orgId": org_a
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "userId": platform_user, "orgId": org_a, "role": "member", "epoch": 7
        })))
        .expect(1)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/epochs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "epoch": 8, "role": "member"
        })))
        .expect(1)
        .mount(&platform)
        .await;
    let mut verifier =
        HttpPlatformMemberVerifier::new("https://platform.example", "x".repeat(32)).unwrap();
    verifier.origin = Url::parse(&platform.uri()).unwrap();
    let bridge = TeamBridge::new(verifier, PgTeamMemberLinks::new(pool.clone()));
    assert!(matches!(
        bridge.resolve_team("stale-assertion", org_a, team_a).await,
        Err(BridgeError::Unauthorized)
    ));
    platform.verify().await;

    assert!(
        links
            .linked_member(user, PlatformOrgId::new(org_b).unwrap())
            .await
            .unwrap()
            .is_none()
    );

    sqlx::query("DELETE FROM team_user WHERE team_id = $1 AND user_id = $2")
        .bind(team_a)
        .bind(macro_user)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO team_user (team_id, user_id, team_role) VALUES ($1, $2, 'admin')")
        .bind(team_b)
        .bind(macro_user)
        .execute(&pool)
        .await
        .unwrap();
    let b = links
        .linked_member(user, PlatformOrgId::new(org_b).unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(b.team_id, team_b);
    assert_eq!(b.role, PlatformRole::Admin);
    assert!(
        links
            .linked_member(user, PlatformOrgId::new(org_a).unwrap())
            .await
            .unwrap()
            .is_none()
    );

    sqlx::query("DELETE FROM team_user WHERE team_id = $1 AND user_id = $2")
        .bind(team_b)
        .bind(macro_user)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        links
            .linked_member(user, PlatformOrgId::new(org_b).unwrap())
            .await
            .unwrap()
            .is_none()
    );
}

/// The workspace's team invite targets the organization linked to the
/// member's own team, read here, and never another the browser happens to be
/// signed in to on the platform.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_team_reads_only_its_own_linked_platform_org(pool: PgPool) {
    let linked_team = Uuid::parse_str("34343434-2222-4222-8222-343434343434").unwrap();
    let other_team = Uuid::parse_str("56565656-3333-4333-8333-565656565656").unwrap();
    let unlinked_team = Uuid::parse_str("78787878-4444-4444-8444-787878787878").unwrap();
    let linked_org = Uuid::parse_str("9a9a9a9a-5555-4555-8555-9a9a9a9a9a9a").unwrap();
    let other_org = Uuid::parse_str("bcbcbcbc-6666-4666-8666-bcbcbcbcbcbc").unwrap();

    // A team has one owner, and an owner one team.
    for (n, team) in [(1u8, linked_team), (2, other_team), (3, unlinked_team)] {
        let owner = format!("macro|link-owner-{n}@bridged.invalid");
        let email = format!("link-owner-{n}@bridged.invalid");
        let owner_uuid = Uuid::from_u128(0x1212_1212_1111_4111_8111_1212_1212_1200 + u128::from(n));
        sqlx::query(
            "INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES ($1, $2, $3, $4)",
        )
        .bind(owner_uuid)
        .bind(&owner)
        .bind(&email)
        .bind(format!("cus_link_fixture_{n}"))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(r#"INSERT INTO "User" (id, email, macro_user_id) VALUES ($1, $2, $3)"#)
            .bind(&owner)
            .bind(&email)
            .bind(owner_uuid)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO team (id, name, owner_id) VALUES ($1, $2, $3)")
            .bind(team)
            .bind(format!("T{n}"))
            .bind(&owner)
            .execute(&pool)
            .await
            .unwrap();
    }
    for (org, team) in [(linked_org, linked_team), (other_org, other_team)] {
        sqlx::query(
            "INSERT INTO amalgament_team_link (platform_org_id, macro_team_id) VALUES ($1, $2)",
        )
        .bind(org)
        .bind(team)
        .execute(&pool)
        .await
        .unwrap();
    }

    let links = PgTeamMemberLinks::new(pool);
    assert_eq!(
        links.platform_org_of_team(linked_team).await.unwrap(),
        Some(linked_org)
    );
    assert_eq!(
        links.platform_org_of_team(other_team).await.unwrap(),
        Some(other_org)
    );
    assert_eq!(
        links.platform_org_of_team(unlinked_team).await.unwrap(),
        None
    );
}
