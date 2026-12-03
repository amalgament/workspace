//! First arrival against a migrated MacroDB, a stand-in platform (Wiremock)
//! and a stand-in identity provider that writes the rows Macro's create-user
//! webhook writes.

use std::sync::atomic::{AtomicUsize, Ordering};

use macro_auth::amalgament::{PlatformOrgId, PlatformUserId};
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use url::Url;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_partial_json, header, method, path},
};

use super::*;
use crate::{
    domain::amalgament::{TeamBridge, TeamMemberLinks},
    outbound::amalgament::{HttpPlatformMemberVerifier, PgTeamMemberLinks},
};

const OWNER: &str = "bbbbbbbb-2222-4222-8222-bbbbbbbbbbbb";
const COLLEAGUE: &str = "b0b0b0b0-2222-4222-8222-b0b0b0b0b0b0";
const ORG: &str = "aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa";
const OWNER_EMAIL: &str = "owner@arrival.invalid";
const COLLEAGUE_EMAIL: &str = "colleague@arrival.invalid";
const BRIDGE_KEY: &str = "kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk";

fn uuid(value: &str) -> Uuid {
    Uuid::parse_str(value).unwrap()
}

/// Stands in for FusionAuth plus the `user.create` webhook: writes the Macro
/// user and profile rows for a new address, refuses a taken one.
struct WebhookAccounts {
    pool: PgPool,
    calls: AtomicUsize,
}

impl WebhookAccounts {
    fn new(pool: &PgPool) -> Self {
        Self {
            pool: pool.clone(),
            calls: AtomicUsize::new(0),
        }
    }
}

impl MacroAccounts for WebhookAccounts {
    async fn create_account(
        &self,
        fusionauth_user_id: Uuid,
        email: &VerifiedEmail,
    ) -> Result<AccountCreation, BridgeError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let inserted = sqlx::query(
            "INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES ($1, $2, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(fusionauth_user_id)
        .bind(email.as_str())
        .bind(format!("cus_{fusionauth_user_id}"))
        .execute(&self.pool)
        .await
        .unwrap();
        if inserted.rows_affected() == 0 {
            return Ok(AccountCreation::EmailTaken);
        }
        sqlx::query(r#"INSERT INTO "User" (id, email, macro_user_id) VALUES ($1, $2, $3)"#)
            .bind(format!("macro|{}", email.as_str()))
            .bind(email.as_str())
            .bind(fusionauth_user_id)
            .execute(&self.pool)
            .await
            .unwrap();
        Ok(AccountCreation::Created)
    }
}

fn member(user: &str, role: PlatformRole, email: Option<&str>) -> CurrentPlatformMember {
    CurrentPlatformMember {
        user_id: PlatformUserId::new(uuid(user)).unwrap(),
        org_id: PlatformOrgId::new(uuid(ORG)).unwrap(),
        role,
        email: email.and_then(VerifiedEmail::parse),
        org_name: Some("Field Operations".to_string()),
    }
}

async fn count(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

async fn role_of(pool: &PgPool, user: &str) -> String {
    sqlx::query_scalar("SELECT team_role::text FROM team_user WHERE user_id = $1")
        .bind(user)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A platform that verifies one assertion for `user` and reports the
/// profile only to a caller sending the bridge key.
async fn platform_for(user: &str, role: &str, email: &str) -> MockServer {
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/verify"))
        .and(header("x-amalgament-bridge-key", BRIDGE_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "userId": user, "orgId": ORG, "role": role, "epoch": 3,
            "email": email, "orgName": "Field Operations"
        })))
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/epochs"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "epoch": 3, "role": role })),
        )
        .mount(&platform)
        .await;
    platform
}

fn bridge(
    platform: &MockServer,
    pool: &PgPool,
) -> TeamBridge<HttpPlatformMemberVerifier, PgTeamMemberLinks> {
    let mut verifier =
        HttpPlatformMemberVerifier::new("https://platform.example", BRIDGE_KEY.to_string())
            .unwrap();
    verifier.origin = Url::parse(&platform.uri()).unwrap();
    TeamBridge::new(verifier, PgTeamMemberLinks::new(pool.clone()))
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn first_owner_creates_the_team_and_a_colleague_joins_it(pool: PgPool) {
    let arrivals = PgFirstArrivals::new(pool.clone(), WebhookAccounts::new(&pool));

    // The owner launches: account, team named for the organization, links.
    let platform = platform_for(OWNER, "owner", OWNER_EMAIL).await;
    let (_, owner) = bridge(&platform, &pool)
        .resolve_session_actor("assertion", uuid(ORG), &arrivals)
        .await
        .unwrap();
    assert_eq!(owner.macro_user_id.as_ref(), "macro|owner@arrival.invalid");
    assert_eq!(owner.team_name, "Field Operations");
    assert_eq!(owner.role, PlatformRole::Owner);
    let owner_id: String = sqlx::query_scalar("SELECT owner_id FROM team WHERE id = $1")
        .bind(owner.team_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(owner_id, "macro|owner@arrival.invalid");
    // An Amalgament workspace starts with CRM on. The team reads as CRM
    // enabled the way the product reads it; the old per-team switch in
    // team_crm_settings is retired and held false by the database.
    let team = {
        use teams::domain::team_repo::TeamRepository as _;
        teams::outbound::team_repo::TeamRepositoryImpl::new(pool.clone())
            .get_team_by_id(&owner.team_id)
            .await
            .unwrap()
            .team
    };
    assert!(team.crm_enabled());
    // The settings row itself is still written for the new team.
    let settings_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM team_crm_settings WHERE team_id = $1")
            .bind(owner.team_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(settings_rows, 1);
    // The account carries the id derived from the platform user.
    assert_eq!(
        count(
            &pool,
            &format!("SELECT count(*) FROM macro_user WHERE id = '{OWNER}'")
        )
        .await,
        1
    );

    // A platform member joins the same team as a member, not an owner.
    let platform = platform_for(COLLEAGUE, "member", COLLEAGUE_EMAIL).await;
    let (_, colleague) = bridge(&platform, &pool)
        .resolve_session_actor("assertion", uuid(ORG), &arrivals)
        .await
        .unwrap();
    assert_eq!(colleague.team_id, owner.team_id);
    assert_eq!(colleague.role, PlatformRole::Member);
    assert_eq!(
        role_of(&pool, "macro|colleague@arrival.invalid").await,
        "member"
    );
    assert_eq!(count(&pool, "SELECT count(*) FROM team").await, 1);
    let seats: i32 = sqlx::query_scalar("SELECT seat_count FROM team WHERE id = $1")
        .bind(owner.team_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(seats, 2);

    // A second launch of a linked member provisions nothing.
    let platform = platform_for(OWNER, "owner", OWNER_EMAIL).await;
    bridge(&platform, &pool)
        .resolve_session_actor("assertion", uuid(ORG), &arrivals)
        .await
        .unwrap();
    assert_eq!(arrivals.accounts.calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        count(&pool, "SELECT count(*) FROM amalgament_user_link").await,
        2
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_existing_unlinked_account_is_refused_and_nothing_is_written(pool: PgPool) {
    let accounts = WebhookAccounts::new(&pool);
    // Someone already has a Macro account with this address.
    accounts
        .create_account(
            uuid("99999999-9999-4999-8999-999999999999"),
            &VerifiedEmail::parse(OWNER_EMAIL).unwrap(),
        )
        .await
        .unwrap();
    let arrivals = PgFirstArrivals::new(pool.clone(), accounts);
    assert_eq!(
        arrivals
            .provision(&member(OWNER, PlatformRole::Owner, Some(OWNER_EMAIL)))
            .await
            .unwrap_err(),
        BridgeError::AccountExistsUnlinked
    );
    assert_eq!(arrivals.accounts.calls.load(Ordering::SeqCst), 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM team").await, 0);
    assert_eq!(
        count(&pool, "SELECT count(*) FROM amalgament_user_link").await,
        0
    );
    assert_eq!(
        count(&pool, "SELECT count(*) FROM amalgament_team_link").await,
        0
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn no_verified_email_is_refused(pool: PgPool) {
    let arrivals = PgFirstArrivals::new(pool.clone(), WebhookAccounts::new(&pool));
    assert_eq!(
        arrivals
            .provision(&member(OWNER, PlatformRole::Owner, None))
            .await
            .unwrap_err(),
        BridgeError::EmailUnverified
    );
    assert_eq!(arrivals.accounts.calls.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_user_already_on_another_team_is_refused(pool: PgPool) {
    let accounts = WebhookAccounts::new(&pool);
    // A launch that created the account, after which something else (an
    // email-domain auto-join) put it on an unrelated team.
    accounts
        .create_account(uuid(OWNER), &VerifiedEmail::parse(OWNER_EMAIL).unwrap())
        .await
        .unwrap();
    let other_team = uuid("dddddddd-4444-4444-8444-dddddddddddd");
    sqlx::query("INSERT INTO team (id, name, owner_id) VALUES ($1, 'Elsewhere', 'macro|owner@arrival.invalid')")
        .bind(other_team)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO team_user (team_id, user_id, team_role) VALUES ($1, $2, 'member')")
        .bind(other_team)
        .bind("macro|owner@arrival.invalid")
        .execute(&pool)
        .await
        .unwrap();
    let arrivals = PgFirstArrivals::new(pool.clone(), accounts);
    assert_eq!(
        arrivals
            .provision(&member(OWNER, PlatformRole::Owner, Some(OWNER_EMAIL)))
            .await
            .unwrap_err(),
        BridgeError::MemberOfAnotherTeam
    );
    assert_eq!(
        count(&pool, "SELECT count(*) FROM amalgament_user_link").await,
        0
    );
    assert_eq!(count(&pool, "SELECT count(*) FROM team").await, 1);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_unfinished_launch_is_resumed(pool: PgPool) {
    let accounts = WebhookAccounts::new(&pool);
    // The account exists with the bridge's id, but the launch stopped before
    // the team and links were committed.
    accounts
        .create_account(uuid(OWNER), &VerifiedEmail::parse(OWNER_EMAIL).unwrap())
        .await
        .unwrap();
    let arrivals = PgFirstArrivals::new(pool.clone(), accounts);
    arrivals
        .provision(&member(OWNER, PlatformRole::Admin, Some(OWNER_EMAIL)))
        .await
        .unwrap();
    assert_eq!(count(&pool, "SELECT count(*) FROM macro_user").await, 1);
    assert_eq!(
        count(&pool, "SELECT count(*) FROM amalgament_user_link").await,
        1
    );
    assert_eq!(role_of(&pool, "macro|owner@arrival.invalid").await, "admin");
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn concurrent_launches_create_one_account_one_team_and_one_link(pool: PgPool) {
    let arrivals = PgFirstArrivals::new(pool.clone(), WebhookAccounts::new(&pool));
    let owner = member(OWNER, PlatformRole::Owner, Some(OWNER_EMAIL));
    let colleague = member(COLLEAGUE, PlatformRole::Member, Some(COLLEAGUE_EMAIL));

    // Two tabs of the owner and a colleague, all at once, on an organization
    // with no team yet.
    let (first, second, third) = tokio::join!(
        arrivals.provision(&owner),
        arrivals.provision(&owner),
        arrivals.provision(&colleague),
    );
    first.unwrap();
    second.unwrap();
    third.unwrap();

    assert_eq!(arrivals.accounts.calls.load(Ordering::SeqCst), 2);
    assert_eq!(count(&pool, "SELECT count(*) FROM macro_user").await, 2);
    assert_eq!(count(&pool, "SELECT count(*) FROM team").await, 1);
    assert_eq!(
        count(&pool, "SELECT count(*) FROM amalgament_team_link").await,
        1
    );
    assert_eq!(
        count(&pool, "SELECT count(*) FROM amalgament_user_link").await,
        2
    );
    assert_eq!(count(&pool, "SELECT count(*) FROM team_user").await, 2);
}

#[tokio::test]
async fn fusionauth_accounts_are_created_with_the_given_id_verified_and_registered() {
    let fusionauth = MockServer::start().await;
    let id = uuid(OWNER);
    Mock::given(method("POST"))
        .and(path(format!("/api/user/{id}")))
        .and(body_partial_json(serde_json::json!({
            "skipVerification": true,
            "user": { "email": OWNER_EMAIL }
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "user": { "id": id, "email": OWNER_EMAIL }
        })))
        .expect(1)
        .mount(&fusionauth)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/api/user/registration/{id}")))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&fusionauth)
        .await;
    let client = Arc::new(FusionAuthClient::new(
        "api-key".to_string(),
        "application".to_string(),
        "secret".to_string(),
        fusionauth.uri(),
        "https://app.invalid/redirect".to_string(),
        "google".to_string(),
        "google-secret".to_string(),
    ));
    let accounts = FusionAuthMacroAccounts::new(client.clone());
    assert_eq!(
        accounts
            .create_account(id, &VerifiedEmail::parse(OWNER_EMAIL).unwrap())
            .await
            .unwrap(),
        AccountCreation::Created
    );
    fusionauth.verify().await;

    // A taken address belongs to another FusionAuth user.
    fusionauth.reset().await;
    Mock::given(method("POST"))
        .and(path(format!("/api/user/{id}")))
        .respond_with(ResponseTemplate::new(400).set_body_string(
            r#"{"fieldErrors":{"user.email":[{"code":"[duplicate]user.email"}]}}"#,
        ))
        .mount(&fusionauth)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/api/user/registration/{id}")))
        .respond_with(ResponseTemplate::new(404))
        .mount(&fusionauth)
        .await;
    assert_eq!(
        accounts
            .create_account(id, &VerifiedEmail::parse(OWNER_EMAIL).unwrap())
            .await
            .unwrap(),
        AccountCreation::EmailTaken
    );
}

const STAFF: &str = "c0c0c0c0-3333-4333-8333-c0c0c0c0c0c0";
const SEAT_EMAIL: &str = "support+aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa@support.amalgament.com";

/// A staff support seat: its own account on the organization's existing team
/// as admin, never the team's owner, never a paid seat, and reported as
/// support by the links the session checks read.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn support_gets_a_seat_of_its_own_on_the_existing_team(pool: PgPool) {
    let arrivals = PgFirstArrivals::new(pool.clone(), WebhookAccounts::new(&pool));

    // An organization Amalgament set up has no workspace yet: support opens
    // it, as admin, holding the team's owner row for now, not a paid seat.
    let platform = platform_for(STAFF, "support", SEAT_EMAIL).await;
    let (_, seat) = bridge(&platform, &pool)
        .resolve_session_actor("assertion", uuid(ORG), &arrivals)
        .await
        .unwrap();
    assert_eq!(count(&pool, "SELECT count(*) FROM team").await, 1);
    let held: (String, i32) = sqlx::query_as("SELECT owner_id, seat_count FROM team WHERE id = $1")
        .bind(seat.team_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(held, (format!("macro|{SEAT_EMAIL}"), 0));

    // The client's owner arrives: joins that team and takes its owner row.
    let platform = platform_for(OWNER, "owner", OWNER_EMAIL).await;
    let (_, owner) = bridge(&platform, &pool)
        .resolve_session_actor("assertion", uuid(ORG), &arrivals)
        .await
        .unwrap();
    assert_eq!(seat.team_id, owner.team_id);
    let owner_row: String = sqlx::query_scalar("SELECT owner_id FROM team WHERE id = $1")
        .bind(owner.team_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(owner_row, format!("macro|{OWNER_EMAIL}"));
    assert_eq!(
        role_of(&pool, &format!("macro|{OWNER_EMAIL}")).await,
        "owner"
    );
    let platform = platform_for(STAFF, "support", SEAT_EMAIL).await;
    assert_eq!(seat.role, PlatformRole::Support);
    assert_eq!(seat.macro_user_id.as_ref(), format!("macro|{SEAT_EMAIL}"));
    assert_eq!(
        role_of(&pool, &format!("macro|{SEAT_EMAIL}")).await,
        "admin"
    );
    // Its own account id, derived from (staff user, organization).
    let seat_id = seat_account_id(
        PlatformUserId::new(uuid(STAFF)).unwrap(),
        PlatformOrgId::new(uuid(ORG)).unwrap(),
    );
    assert_ne!(seat_id, uuid(STAFF));
    assert_eq!(
        count(
            &pool,
            &format!("SELECT count(*) FROM macro_user WHERE id = '{seat_id}'")
        )
        .await,
        1
    );
    // Not a paid seat, not the owner, not a member link.
    let seats: i32 = sqlx::query_scalar("SELECT seat_count FROM team WHERE id = $1")
        .bind(owner.team_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(seats, 1);
    assert_eq!(
        count(&pool, "SELECT count(*) FROM amalgament_user_link").await,
        1
    );
    assert_eq!(
        count(&pool, "SELECT count(*) FROM amalgament_staff_seat").await,
        1
    );

    // The links the refresh recheck and billing read.
    let links = PgTeamMemberLinks::new(pool.clone());
    let seat_user = MacroUserIdStr::parse_from_str(&format!("macro|{SEAT_EMAIL}"))
        .unwrap()
        .into_owned();
    assert!(links.is_support_seat(&seat_user).await.unwrap());
    assert_eq!(
        links.platform_identity_of(&seat_user).await.unwrap(),
        Some((
            PlatformUserId::new(uuid(STAFF)).unwrap(),
            PlatformOrgId::new(uuid(ORG)).unwrap()
        ))
    );
    let owner_user = MacroUserIdStr::parse_from_str("macro|owner@arrival.invalid")
        .unwrap()
        .into_owned();
    assert!(!links.is_support_seat(&owner_user).await.unwrap());

    // A second launch provisions nothing.
    bridge(&platform, &pool)
        .resolve_session_actor("assertion", uuid(ORG), &arrivals)
        .await
        .unwrap();
    assert_eq!(
        count(&pool, "SELECT count(*) FROM amalgament_staff_seat").await,
        1
    );

    // If the seat's team role is changed by hand, it no longer matches support.
    sqlx::query("UPDATE team_user SET team_role = 'member' WHERE user_id = $1")
        .bind(format!("macro|{SEAT_EMAIL}"))
        .execute(&pool)
        .await
        .unwrap();
    let drifted = bridge(&platform, &pool)
        .resolve_session_actor("assertion", uuid(ORG), &arrivals)
        .await;
    assert!(matches!(drifted, Err(BridgeError::NotFound)));
}

/// An organization whose owner left (a staff member's own membership turned
/// into support access) and whose client then accepted ownership: the new
/// platform owner's first arrival takes the team's owner row; an admin's
/// does not.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_new_platform_owner_takes_the_owner_row_from_one_who_left(pool: PgPool) {
    let arrivals = PgFirstArrivals::new(pool.clone(), WebhookAccounts::new(&pool));
    let platform = platform_for(OWNER, "owner", OWNER_EMAIL).await;
    let (_, first) = bridge(&platform, &pool)
        .resolve_session_actor("assertion", uuid(ORG), &arrivals)
        .await
        .unwrap();
    let owner_row = |pool: PgPool, team: Uuid| async move {
        sqlx::query_scalar::<_, String>("SELECT owner_id FROM team WHERE id = $1")
            .bind(team)
            .fetch_one(&pool)
            .await
            .unwrap()
    };

    let platform = platform_for(COLLEAGUE, "admin", COLLEAGUE_EMAIL).await;
    bridge(&platform, &pool)
        .resolve_session_actor("assertion", uuid(ORG), &arrivals)
        .await
        .unwrap();
    assert_eq!(
        owner_row(pool.clone(), first.team_id).await,
        format!("macro|{OWNER_EMAIL}")
    );

    const NEW_OWNER: &str = "c0c0c0c0-2222-4222-8222-c0c0c0c0c0c0";
    const NEW_OWNER_EMAIL: &str = "new-owner@arrival.invalid";
    let platform = platform_for(NEW_OWNER, "owner", NEW_OWNER_EMAIL).await;
    let (_, new_owner) = bridge(&platform, &pool)
        .resolve_session_actor("assertion", uuid(ORG), &arrivals)
        .await
        .unwrap();
    assert_eq!(new_owner.team_id, first.team_id);
    assert_eq!(
        owner_row(pool.clone(), first.team_id).await,
        format!("macro|{NEW_OWNER_EMAIL}")
    );
}

/// The identity provider's half fails once, after the account was created,
/// the way a registration racing the `user.create.complete` webhook does.
struct RacingAccounts {
    inner: WebhookAccounts,
    failures_left: AtomicUsize,
}

impl MacroAccounts for RacingAccounts {
    async fn create_account(
        &self,
        fusionauth_user_id: Uuid,
        email: &VerifiedEmail,
    ) -> Result<AccountCreation, BridgeError> {
        let creation = self.inner.create_account(fusionauth_user_id, email).await?;
        if self
            .failures_left
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok()
        {
            return Err(BridgeError::Unavailable);
        }
        Ok(creation)
    }
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_first_arrival_whose_registration_races_still_lands_in_one_launch(pool: PgPool) {
    let arrivals = PgFirstArrivals::new(
        pool.clone(),
        RacingAccounts {
            inner: WebhookAccounts::new(&pool),
            failures_left: AtomicUsize::new(1),
        },
    );
    let platform = platform_for(COLLEAGUE, "member", COLLEAGUE_EMAIL).await;
    // One launch, as after accepting an invitation: no second launch needed.
    let (_, colleague) = bridge(&platform, &pool)
        .resolve_session_actor("assertion", uuid(ORG), &arrivals)
        .await
        .unwrap();
    assert_eq!(colleague.role, PlatformRole::Member);
    assert_eq!(arrivals.accounts.inner.calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        count(&pool, "SELECT count(*) FROM amalgament_user_link").await,
        1
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_first_arrival_that_keeps_failing_is_refused_after_its_retries(pool: PgPool) {
    let arrivals = PgFirstArrivals::new(
        pool.clone(),
        RacingAccounts {
            inner: WebhookAccounts::new(&pool),
            failures_left: AtomicUsize::new(usize::MAX),
        },
    );
    let platform = platform_for(COLLEAGUE, "member", COLLEAGUE_EMAIL).await;
    assert_eq!(
        bridge(&platform, &pool)
            .resolve_session_actor("assertion", uuid(ORG), &arrivals)
            .await
            .unwrap_err(),
        BridgeError::Unavailable
    );
    assert_eq!(arrivals.accounts.inner.calls.load(Ordering::SeqCst), 3);
    assert_eq!(
        count(&pool, "SELECT count(*) FROM amalgament_user_link").await,
        0
    );
}

fn fusionauth_at(server: &MockServer) -> FusionAuthMacroAccounts {
    FusionAuthMacroAccounts::new(Arc::new(FusionAuthClient::new(
        "api-key".into(),
        "application-id".into(),
        "client-secret".into(),
        server.uri(),
        "http://localhost/callback".into(),
        "google-client-id".into(),
        "google-client-secret".into(),
    )))
}

async fn fusionauth_creates(server: &MockServer, id: Uuid) {
    Mock::given(method("POST"))
        .and(path(format!("/api/user/{id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "user": { "id": id.to_string(), "email": COLLEAGUE_EMAIL }
        })))
        .expect(1)
        .mount(server)
        .await;
}

#[tokio::test]
async fn a_registration_that_races_the_webhook_settles_on_retry() {
    let server = MockServer::start().await;
    let id = uuid(COLLEAGUE);
    fusionauth_creates(&server, id).await;
    // The webhook is registering the same user: FusionAuth fails this call,
    // then answers the retry with the registration the webhook made.
    Mock::given(method("POST"))
        .and(path(format!("/api/user/registration/{id}")))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/api/user/registration/{id}")))
        .respond_with(ResponseTemplate::new(400).set_body_string(
            r#"{"fieldErrors":{"registration.applicationId":[{"code":"[duplicate]registration.applicationId"}]}}"#,
        ))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(
        fusionauth_at(&server)
            .create_account(id, &VerifiedEmail::parse(COLLEAGUE_EMAIL).unwrap())
            .await,
        Ok(AccountCreation::Created)
    );
}

#[tokio::test]
async fn a_registration_that_keeps_failing_is_unavailable() {
    let server = MockServer::start().await;
    let id = uuid(COLLEAGUE);
    fusionauth_creates(&server, id).await;
    Mock::given(method("POST"))
        .and(path(format!("/api/user/registration/{id}")))
        .respond_with(ResponseTemplate::new(500))
        .expect(u64::from(REGISTRATION_ATTEMPTS))
        .mount(&server)
        .await;
    assert_eq!(
        fusionauth_at(&server)
            .create_account(id, &VerifiedEmail::parse(COLLEAGUE_EMAIL).unwrap())
            .await,
        Err(BridgeError::Unavailable)
    );
}
