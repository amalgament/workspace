use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::{cowlike::CowLike, user_id::MacroUserIdStr};
use url::Url;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header, method, path},
};

use super::*;
use crate::domain::amalgament::{
    TeamBridge, TeamMemberLinks,
    credits::{PlatformCreditCheck, charge_usage},
};
use crate::outbound::amalgament::PgTeamMemberLinks;

const KEY: &str = "kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk";
const ORG: Uuid = Uuid::from_u128(0xaaaaaaaa_1111_4111_8111_aaaaaaaaaaaa);
const TEAM: Uuid = Uuid::from_u128(0xcccccccc_3333_4333_8333_cccccccccccc);
const OTHER_TEAM: Uuid = Uuid::from_u128(0xeeeeeeee_5555_4555_8555_eeeeeeeeeeee);
const LINKED_PLATFORM_USER: Uuid = Uuid::from_u128(0xbbbbbbbb_2222_4222_8222_bbbbbbbbbbbb);
const TEAMLESS_PLATFORM_USER: Uuid = Uuid::from_u128(0x99999999_7777_4777_8777_999999999999);
const LINKED: &str = "macro|linked@credits.invalid";
const TEAMMATE_UNLINKED: &str = "macro|teammate@credits.invalid";
const TEAMLESS: &str = "macro|teamless@credits.invalid";
const OUTSIDER: &str = "macro|outsider@credits.invalid";

fn verifier(platform: &MockServer) -> HttpPlatformMemberVerifier {
    let mut verifier =
        HttpPlatformMemberVerifier::new("https://platform.example", KEY.to_string()).unwrap();
    // The constructor pins HTTPS in production; only the test origin is local.
    verifier.origin = Url::parse(&platform.uri()).unwrap();
    verifier
}

fn user(id: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(id)
        .map(CowLike::into_owned)
        .unwrap()
}

#[tokio::test]
async fn settlement_posts_exact_original_holds_and_reports_replay() {
    let platform = MockServer::start().await;
    let message_id = Uuid::now_v7();
    let reservation_ids = vec![Uuid::now_v7(), Uuid::now_v7()];
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/settle"))
        .and(header(BRIDGE_KEY_HEADER, KEY))
        .and(body_json(serde_json::json!({
            "orgId": ORG,
            "product": "macro",
            "messageId": message_id,
            "reservationIds": reservation_ids,
            "message": {
                "tier": "standard",
                "inputTokens": "10",
                "cachedInputTokens": "2",
                "outputTokens": "5",
                "providerCostMicros": "1300",
            },
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "chargedMinor": "1", "replayed": true,
        })))
        .expect(1)
        .mount(&platform)
        .await;
    let message = PrepaidMessage {
        organization_id: PlatformOrgId::new(ORG).unwrap(),
        message_id,
        reservation_ids,
        line: ChargeLine {
            tier: ChargeTier::Standard,
            input_tokens: 10,
            cached_input_tokens: 2,
            output_tokens: 5,
            cost_micros: 1300,
        },
    };
    assert_eq!(
        verifier(&platform).settle_message(&message).await,
        Ok(MessageSettlement {
            charged_minor: 1,
            replayed: true,
            exceeded_minor: 0,
            uncharged_minor: 0,
        })
    );
    platform.verify().await;
}

#[tokio::test]
async fn settlement_distinguishes_conflicting_facts_from_outage() {
    let message = PrepaidMessage {
        organization_id: PlatformOrgId::new(ORG).unwrap(),
        message_id: Uuid::now_v7(),
        reservation_ids: vec![Uuid::now_v7()],
        line: ChargeLine {
            tier: ChargeTier::Premium,
            input_tokens: 1,
            cached_input_tokens: 0,
            output_tokens: 1,
            cost_micros: 100,
        },
    };
    for (status, expected) in [
        (404, SettleMessageError::Conflict),
        (409, SettleMessageError::Conflict),
        (423, SettleMessageError::Held),
        (429, SettleMessageError::Unavailable),
        (503, SettleMessageError::Unavailable),
    ] {
        let platform = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/bridge/credits/settle"))
            .respond_with(ResponseTemplate::new(status))
            .mount(&platform)
            .await;
        assert_eq!(
            verifier(&platform).settle_message(&message).await,
            Err(expected)
        );
    }
}

#[tokio::test]
async fn release_posts_exact_hold_without_a_membership_lookup() {
    let platform = MockServer::start().await;
    let message_id = Uuid::now_v7();
    let attempt_id = Uuid::now_v7();
    let reservation_id = Uuid::now_v7();
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/release"))
        .and(header(BRIDGE_KEY_HEADER, KEY))
        .and(body_json(serde_json::json!({
            "orgId": ORG,
            "product": "macro",
            "messageId": message_id,
            "attemptId": attempt_id,
            "reservationId": reservation_id,
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"released": true})),
        )
        .expect(1)
        .mount(&platform)
        .await;
    assert_eq!(
        verifier(&platform)
            .release_attempt(
                PlatformOrgId::new(ORG).unwrap(),
                message_id,
                attempt_id,
                reservation_id
            )
            .await,
        Ok(true)
    );
    platform.verify().await;
}

#[tokio::test]
async fn trim_posts_the_attempt_usage_and_maps_every_answer() {
    let message_id = Uuid::now_v7();
    let attempt_id = Uuid::now_v7();
    let reservation_id = Uuid::now_v7();
    let line = ChargeLine {
        tier: ChargeTier::Premium,
        input_tokens: 40_000,
        cached_input_tokens: 1_000,
        output_tokens: 2_000,
        cost_micros: 12_000,
    };
    for (status, body, expected) in [
        (
            200,
            serde_json::json!({"amountMinor": "3", "trimmed": true}),
            Ok(TrimmedHold {
                amount_minor: 3,
                trimmed: true,
                raised: false,
            }),
        ),
        (
            200,
            serde_json::json!({"amountMinor": "180", "trimmed": false}),
            Ok(TrimmedHold {
                amount_minor: 180,
                trimmed: false,
                raised: false,
            }),
        ),
        (404, serde_json::json!({}), Err(TrimAttemptError::Conflict)),
        (409, serde_json::json!({}), Err(TrimAttemptError::Conflict)),
        (422, serde_json::json!({}), Err(TrimAttemptError::Conflict)),
        (
            503,
            serde_json::json!({}),
            Err(TrimAttemptError::Unavailable),
        ),
    ] {
        let platform = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/bridge/credits/trim"))
            .and(header(BRIDGE_KEY_HEADER, KEY))
            .and(body_json(serde_json::json!({
                "orgId": ORG,
                "product": "macro",
                "messageId": message_id,
                "attemptId": attempt_id,
                "reservationId": reservation_id,
                "attempt": {
                    "tier": "premium",
                    "inputTokens": "40000",
                    "cachedInputTokens": "1000",
                    "outputTokens": "2000",
                    "providerCostMicros": "12000",
                },
            })))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .expect(1)
            .mount(&platform)
            .await;
        assert_eq!(
            verifier(&platform)
                .trim_attempt(
                    PlatformOrgId::new(ORG).unwrap(),
                    message_id,
                    attempt_id,
                    reservation_id,
                    &line,
                )
                .await,
            expected
        );
        platform.verify().await;
    }
}

/// LINKED: user link, on TEAM, which is linked to ORG.
/// TEAMMATE_UNLINKED: on TEAM, no user link.
/// TEAMLESS: user link, on OTHER_TEAM, which is not linked.
/// OUTSIDER: no link, no team.
async fn seed(pool: &PgPool) {
    for (n, id) in [LINKED, TEAMMATE_UNLINKED, TEAMLESS, OUTSIDER]
        .iter()
        .enumerate()
    {
        let macro_user_uuid = Uuid::from_u128(0x1000 + n as u128);
        let email = id.trim_start_matches("macro|");
        sqlx::query(
            "INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES ($1, $2, $3, $4)",
        )
        .bind(macro_user_uuid)
        .bind(id)
        .bind(email)
        .bind(format!("cus_credits_{n}"))
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(r#"INSERT INTO "User" (id, email, macro_user_id) VALUES ($1, $2, $3)"#)
            .bind(id)
            .bind(email)
            .bind(macro_user_uuid)
            .execute(pool)
            .await
            .unwrap();
    }
    for (team, owner) in [(TEAM, LINKED), (OTHER_TEAM, TEAMLESS)] {
        sqlx::query("INSERT INTO team (id, name, owner_id) VALUES ($1, 'T', $2)")
            .bind(team)
            .bind(owner)
            .execute(pool)
            .await
            .unwrap();
    }
    for (team, member) in [
        (TEAM, LINKED),
        (TEAM, TEAMMATE_UNLINKED),
        (OTHER_TEAM, TEAMLESS),
    ] {
        sqlx::query(
            "INSERT INTO team_user (team_id, user_id, team_role) VALUES ($1, $2, 'member')",
        )
        .bind(team)
        .bind(member)
        .execute(pool)
        .await
        .unwrap();
    }
    for (platform_user, macro_user) in [
        (LINKED_PLATFORM_USER, LINKED),
        (TEAMLESS_PLATFORM_USER, TEAMLESS),
    ] {
        sqlx::query(
            "INSERT INTO amalgament_user_link (platform_user_id, macro_user_id) VALUES ($1, $2)",
        )
        .bind(platform_user)
        .bind(macro_user)
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO amalgament_team_link (platform_org_id, macro_team_id) VALUES ($1, $2)",
    )
    .bind(ORG)
    .bind(TEAM)
    .execute(pool)
    .await
    .unwrap();
}

async fn usage(
    pool: &PgPool,
    id: u128,
    user: &str,
    total: Option<f32>,
    counted: bool,
    age_seconds: f64,
) {
    sqlx::query(
        r#"INSERT INTO ai_usage (id, feature, user_id, model, input_tokens, output_tokens, total, count_usage, created_at)
           VALUES ($1, 'chat', $2, 'claude-opus-5-5', 10, 10, $3, $4, NOW() - make_interval(secs => $5))"#,
    )
    .bind(Uuid::from_u128(id))
    .bind(user)
    .bind(total)
    .bind(counted)
    .bind(age_seconds)
    .execute(pool)
    .await
    .unwrap();
}

async fn batch_of(pool: &PgPool, id: u128) -> Option<Uuid> {
    sqlx::query_scalar("SELECT amalgament_charge_batch_id FROM ai_usage WHERE id = $1")
        .bind(Uuid::from_u128(id))
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn credit_check_resolves_links_before_asking_the_platform(pool: PgPool) {
    seed(&pool).await;
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/check"))
        .and(header("x-amalgament-bridge-key", KEY))
        .and(body_json(serde_json::json!({
            "orgId": ORG,
            "userId": LINKED_PLATFORM_USER,
            "pendingCostMicros": "0",
            "pendingMessages": "0",
            "pendingTokens": "0",
            "pendingActions": { "writes": "0", "bulkUnits": "0", "importUnits": "0" },
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "allowed": false, "reason": "limit_reached" })),
        )
        .expect(1)
        .mount(&platform)
        .await;
    let bridge = TeamBridge::new(verifier(&platform), PgTeamMemberLinks::new(pool.clone()));

    assert_eq!(
        bridge
            .credit_check(&user(LINKED), 100_000_000)
            .await
            .unwrap(),
        PlatformCreditCheck::Denied(PlatformCreditDenial::LimitReached)
    );
    // Neither of these reaches the platform: `expect(1)` above.
    assert_eq!(
        bridge
            .credit_check(&user(OUTSIDER), 100_000_000)
            .await
            .unwrap(),
        PlatformCreditCheck::NotLinked
    );
    assert_eq!(
        bridge
            .credit_check(&user(TEAMMATE_UNLINKED), 100_000_000)
            .await
            .unwrap(),
        PlatformCreditCheck::NotLinked
    );
    // A platform user whose team is not linked is still governed: refused.
    assert_eq!(
        bridge
            .credit_check(&user(TEAMLESS), 100_000_000)
            .await
            .unwrap(),
        PlatformCreditCheck::Denied(PlatformCreditDenial::NotMember)
    );
    platform.verify().await;
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn reservation_resolves_the_current_users_platform_identity(pool: PgPool) {
    seed(&pool).await;
    let platform = MockServer::start().await;
    let message_id = Uuid::now_v7();
    let attempt_id = Uuid::now_v7();
    let reservation_id = Uuid::now_v7();
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/reserve"))
        .and(header("x-amalgament-bridge-key", KEY))
        .and(body_json(serde_json::json!({
            "orgId": ORG,
            "userId": LINKED_PLATFORM_USER,
            "product": "macro",
            "messageId": message_id,
            "attemptId": attempt_id,
            "maxProviderCostMicros": "0",
            "maxTokens": "1",
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "reservationId": reservation_id,
            "amountMinor": "5",
            "replayed": false,
        })))
        .expect(1)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/arm"))
        .and(header("x-amalgament-bridge-key", KEY))
        .and(body_json(serde_json::json!({
            "orgId": ORG,
            "userId": LINKED_PLATFORM_USER,
            "product": "macro",
            "messageId": message_id,
            "attemptId": attempt_id,
            "reservationId": reservation_id,
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"armed": true})))
        .expect(1)
        .mount(&platform)
        .await;
    let bridge = TeamBridge::new(verifier(&platform), PgTeamMemberLinks::new(pool.clone()));
    assert_eq!(
        bridge
            .reserve_ai_attempt(
                &user(LINKED),
                message_id,
                attempt_id,
                0,
                1,
                HoldPricing::Ai,
                false
            )
            .await
            .unwrap(),
        AttemptHold::Held(AttemptReservation {
            reservation_id,
            organization_id: ORG,
            amount_minor: 5,
            replayed: false,
        })
    );
    sqlx::query!(
        "DELETE FROM team_user WHERE user_id = $1 AND team_id = $2",
        LINKED,
        TEAM
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        bridge
            .arm_ai_attempt(&user(LINKED), ORG, message_id, attempt_id, reservation_id)
            .await
            .unwrap()
    );
    assert_eq!(
        bridge
            .reserve_ai_attempt(
                &user(OUTSIDER),
                message_id,
                attempt_id,
                0,
                1,
                HoldPricing::Ai,
                false
            )
            .await,
        Err(ReserveAttemptError::NotMember)
    );
    assert_eq!(
        bridge
            .reserve_ai_attempt(
                &user(TEAMLESS),
                message_id,
                attempt_id,
                0,
                1,
                HoldPricing::Ai,
                false
            )
            .await,
        Err(ReserveAttemptError::NotMember)
    );
    platform.verify().await;
}

/// Listed staff's hold: the platform answers `{unbilled: true}` and holds
/// nothing. That is its own answer, never a hold, and an unbilled answer that
/// also carries a hold is a conflict, not either.
#[tokio::test]
async fn an_unbilled_hold_answer_is_its_own_answer_never_a_hold() {
    let org = PlatformOrgId::new(ORG).unwrap();
    let person = PlatformUserId::new(LINKED_PLATFORM_USER).unwrap();
    for (body, expected) in [
        (
            serde_json::json!({ "unbilled": true }),
            Ok(AttemptHold::Unbilled {
                organization_id: ORG,
            }),
        ),
        (
            serde_json::json!({
                "unbilled": true,
                "reservationId": Uuid::now_v7(),
                "amountMinor": "5",
                "replayed": false,
            }),
            Err(ReserveAttemptError::Conflict),
        ),
        (
            serde_json::json!({ "amountMinor": "5", "replayed": false }),
            Err(ReserveAttemptError::Conflict),
        ),
    ] {
        let platform = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/bridge/credits/reserve"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body.clone()))
            .mount(&platform)
            .await;
        assert_eq!(
            verifier(&platform)
                .reserve_attempt(
                    person,
                    org,
                    Uuid::now_v7(),
                    Uuid::now_v7(),
                    0,
                    1,
                    HoldPricing::Ai,
                    false
                )
                .await,
            expected,
            "{body}"
        );
    }
}

/// A shortfall hold is asked for only when the attempt allows it. Its
/// answer holds the whole quote: a quote unequal to the hold is a conflict,
/// and an older platform's answer without a quote is read as before.
#[tokio::test]
async fn a_shortfall_hold_is_asked_for_and_always_the_whole_quote() {
    let org = PlatformOrgId::new(ORG).unwrap();
    let person = PlatformUserId::new(LINKED_PLATFORM_USER).unwrap();
    let reservation_id = Uuid::now_v7();
    for (allow, answer, expected) in [
        (
            true,
            serde_json::json!({ "amountMinor": "1000", "quotedAmountMinor": "1000" }),
            Ok(1000),
        ),
        // An older platform ignores the flag and sends no quote.
        (true, serde_json::json!({ "amountMinor": "1000" }), Ok(1000)),
        (
            true,
            serde_json::json!({ "amountMinor": "400", "quotedAmountMinor": "1000" }),
            Err(ReserveAttemptError::Conflict),
        ),
        (
            false,
            serde_json::json!({ "amountMinor": "1001", "quotedAmountMinor": "1000" }),
            Err(ReserveAttemptError::Conflict),
        ),
    ] {
        let platform = MockServer::start().await;
        let mut expected_body = serde_json::json!({
            "orgId": ORG,
            "userId": LINKED_PLATFORM_USER,
            "product": "macro",
            "maxProviderCostMicros": "9000000",
            "maxTokens": "500000",
        });
        if allow {
            expected_body["allowShortfall"] = serde_json::json!(true);
        }
        let mut body = answer.clone();
        body["reservationId"] = serde_json::json!(reservation_id);
        body["replayed"] = serde_json::json!(false);
        Mock::given(method("POST"))
            .and(path("/api/v1/bridge/credits/reserve"))
            .and(wiremock::matchers::body_partial_json(expected_body))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .expect(1)
            .mount(&platform)
            .await;
        let held = verifier(&platform)
            .reserve_attempt(
                person,
                org,
                Uuid::now_v7(),
                Uuid::now_v7(),
                9_000_000,
                500_000,
                HoldPricing::Ai,
                allow,
            )
            .await;
        let expected = expected.map(|amount_minor| {
            AttemptHold::Held(AttemptReservation {
                reservation_id,
                organization_id: ORG,
                amount_minor,
                replayed: false,
            })
        });
        assert_eq!(held, expected, "{allow} {answer}");
        platform.verify().await;
    }
}

/// A hold that does not allow a shortfall sends no flag.
#[tokio::test]
async fn a_hold_without_shortfall_sends_no_flag() {
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/reserve"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "reservationId": Uuid::now_v7(),
            "amountMinor": "5",
            "replayed": false,
        })))
        .expect(1)
        .mount(&platform)
        .await;
    verifier(&platform)
        .reserve_attempt(
            PlatformUserId::new(LINKED_PLATFORM_USER).unwrap(),
            PlatformOrgId::new(ORG).unwrap(),
            Uuid::now_v7(),
            Uuid::now_v7(),
            0,
            1,
            HoldPricing::Ai,
            false,
        )
        .await
        .unwrap();
    let sent = &platform.received_requests().await.unwrap()[0];
    let sent: serde_json::Value = serde_json::from_slice(&sent.body).unwrap();
    assert!(sent.get("allowShortfall").is_none(), "{sent}");
}

/// The platform's calls-in-flight refusal (`insufficient_credits` with its
/// busy words) is busy, never no credit.
#[tokio::test]
async fn the_calls_in_flight_refusal_is_busy() {
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/reserve"))
        .respond_with(ResponseTemplate::new(402).set_body_json(serde_json::json!({
            "error": {
                "code": "insufficient_credits",
                "message": "AI is busy with other requests right now. Try again in a moment, or add credit.",
            },
            "requestId": "r",
        })))
        .mount(&platform)
        .await;
    assert_eq!(
        verifier(&platform)
            .reserve_attempt(
                PlatformUserId::new(LINKED_PLATFORM_USER).unwrap(),
                PlatformOrgId::new(ORG).unwrap(),
                Uuid::now_v7(),
                Uuid::now_v7(),
                0,
                1,
                HoldPricing::Ai,
                true,
            )
            .await,
        Err(ReserveAttemptError::Busy)
    );
}

#[tokio::test]
async fn coded_refusals_tell_the_spend_limit_and_a_platform_without_prepaid_ai() {
    let org = PlatformOrgId::new(ORG).unwrap();
    let person = PlatformUserId::new(LINKED_PLATFORM_USER).unwrap();
    for (status, code, expected) in [
        (402, "ai_limit_reached", ReserveAttemptError::LimitReached),
        (402, "insufficient_credits", ReserveAttemptError::Denied),
        (409, "prepaid_off", ReserveAttemptError::PrepaidOff),
        (409, "conflict", ReserveAttemptError::Conflict),
    ] {
        let platform = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/bridge/credits/reserve"))
            .respond_with(
                ResponseTemplate::new(status).set_body_json(serde_json::json!({
                    "error": { "code": code, "message": "refused" },
                    "requestId": "r",
                })),
            )
            .mount(&platform)
            .await;
        assert_eq!(
            verifier(&platform)
                .reserve_attempt(
                    person,
                    org,
                    Uuid::now_v7(),
                    Uuid::now_v7(),
                    0,
                    1,
                    HoldPricing::Ai,
                    false
                )
                .await,
            Err(expected),
            "{status} {code}"
        );
    }
}

#[tokio::test]
async fn agent_action_checks_name_their_purpose() {
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/check"))
        .and(wiremock::matchers::body_partial_json(
            serde_json::json!({ "purpose": "agent_action" }),
        ))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "allowed": true })),
        )
        .expect(1)
        .mount(&platform)
        .await;
    assert_eq!(
        verifier(&platform)
            .check_credit(
                PlatformUserId::new(LINKED_PLATFORM_USER).unwrap(),
                PlatformOrgId::new(ORG).unwrap(),
                PendingUsage::default(),
                CheckPurpose::AgentAction,
            )
            .await,
        Ok(CreditDecision::Allowed)
    );
    platform.verify().await;
}

#[tokio::test]
async fn outside_action_checks_say_whether_they_are_charged_and_map_every_answer() {
    let platform = MockServer::start().await;
    let http = verifier(&platform);
    let check = |charged: bool| {
        let http = &http;
        async move {
            http.check_outside_action(
                PlatformUserId::new(LINKED_PLATFORM_USER).unwrap(),
                PlatformOrgId::new(ORG).unwrap(),
                PendingUsage {
                    actions: ActionUnits {
                        outside_calls: 3,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                charged,
                false,
            )
            .await
        }
    };
    for (body, expected) in [
        (
            serde_json::json!({ "allowed": true, "acknowledged": false }),
            Ok(OutsideDecision {
                acknowledged: false,
                denial: None,
            }),
        ),
        (
            serde_json::json!({ "allowed": false, "acknowledged": false, "reason": "purchase_required" }),
            Ok(OutsideDecision {
                acknowledged: false,
                denial: Some(OutsideDenial::PurchaseRequired),
            }),
        ),
        (
            serde_json::json!({ "allowed": false, "acknowledged": false, "reason": "acknowledgement_required" }),
            Ok(OutsideDecision {
                acknowledged: false,
                denial: Some(OutsideDenial::AcknowledgementRequired),
            }),
        ),
        (
            serde_json::json!({ "allowed": false, "acknowledged": true, "reason": "no_credit" }),
            Ok(OutsideDecision {
                acknowledged: true,
                denial: Some(OutsideDenial::Credit(PlatformCreditDenial::NoCredit)),
            }),
        ),
        (
            serde_json::json!({ "allowed": false, "acknowledged": true, "reason": "not_charged_yet" }),
            Ok(OutsideDecision {
                acknowledged: true,
                denial: Some(OutsideDenial::Credit(PlatformCreditDenial::NotChargedYet)),
            }),
        ),
        // Anything inconsistent fails closed.
        (
            serde_json::json!({ "allowed": true, "acknowledged": true, "reason": "no_credit" }),
            Err(BridgeError::Unavailable),
        ),
        (
            serde_json::json!({ "allowed": false, "acknowledged": true }),
            Err(BridgeError::Unavailable),
        ),
    ] {
        platform.reset().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/bridge/credits/check"))
            .and(wiremock::matchers::body_partial_json(serde_json::json!({
                "purpose": "outside_action",
                "charged": true,
                "pendingActions": { "outsideCalls": "3" },
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .expect(1)
            .mount(&platform)
            .await;
        assert_eq!(check(true).await, expected);
        platform.verify().await;
    }
    platform.reset().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/check"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&platform)
        .await;
    assert_eq!(check(false).await, Err(BridgeError::Unavailable));
}

#[tokio::test]
async fn a_settlement_the_platform_could_not_fully_charge_is_still_settled() {
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/settle"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "chargedMinor": "500", "replayed": false, "exceededMinor": "40", "unchargedMinor": "3",
        })))
        .mount(&platform)
        .await;
    let message = PrepaidMessage {
        organization_id: PlatformOrgId::new(ORG).unwrap(),
        message_id: Uuid::now_v7(),
        reservation_ids: vec![Uuid::now_v7()],
        line: ChargeLine {
            tier: ChargeTier::Premium,
            input_tokens: 1,
            cached_input_tokens: 0,
            output_tokens: 1,
            cost_micros: 100,
        },
    };
    assert_eq!(
        verifier(&platform).settle_message(&message).await,
        Ok(MessageSettlement {
            charged_minor: 500,
            replayed: false,
            exceeded_minor: 40,
            uncharged_minor: 3,
        })
    );
}

#[tokio::test]
async fn platform_reservation_refusals_never_authorize_execution() {
    let org = PlatformOrgId::new(ORG).unwrap();
    let person = PlatformUserId::new(LINKED_PLATFORM_USER).unwrap();
    for (status, expected) in [
        (402, ReserveAttemptError::Denied),
        (404, ReserveAttemptError::NotMember),
        (409, ReserveAttemptError::Conflict),
        (422, ReserveAttemptError::Conflict),
        (429, ReserveAttemptError::Unavailable),
        (503, ReserveAttemptError::Unavailable),
    ] {
        let platform = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/bridge/credits/reserve"))
            .respond_with(ResponseTemplate::new(status))
            .mount(&platform)
            .await;
        assert_eq!(
            verifier(&platform)
                .reserve_attempt(
                    person,
                    org,
                    Uuid::now_v7(),
                    Uuid::now_v7(),
                    0,
                    1,
                    HoldPricing::Ai,
                    false
                )
                .await,
            Err(expected),
            "status {status}"
        );
    }
}

#[tokio::test]
async fn platform_check_answers_map_and_failures_fail_closed() {
    let org = PlatformOrgId::new(ORG).unwrap();
    let person = PlatformUserId::new(LINKED_PLATFORM_USER).unwrap();
    for (status, body, expected) in [
        (
            200,
            serde_json::json!({ "allowed": true }),
            Ok(CreditDecision::Allowed),
        ),
        (
            200,
            serde_json::json!({ "allowed": false, "reason": "no_credit" }),
            Ok(CreditDecision::Denied(PlatformCreditDenial::NoCredit)),
        ),
        (
            200,
            serde_json::json!({ "allowed": false, "reason": "prepaid_required" }),
            Ok(CreditDecision::Denied(
                PlatformCreditDenial::PrepaidRequired,
            )),
        ),
        (
            200,
            serde_json::json!({ "allowed": false, "reason": "not_charged_yet" }),
            Ok(CreditDecision::Denied(PlatformCreditDenial::NotChargedYet)),
        ),
        (
            404,
            serde_json::json!({}),
            Ok(CreditDecision::Denied(PlatformCreditDenial::NotMember)),
        ),
        (401, serde_json::json!({}), Err(BridgeError::Unavailable)),
        (422, serde_json::json!({}), Err(BridgeError::Unavailable)),
        (503, serde_json::json!({}), Err(BridgeError::Unavailable)),
        (
            200,
            serde_json::json!({ "allowed": false, "reason": "something_new" }),
            Err(BridgeError::Unavailable),
        ),
        (
            200,
            serde_json::json!({ "allowed": true, "reason": "no_credit" }),
            Err(BridgeError::Unavailable),
        ),
    ] {
        let platform = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/bridge/credits/check"))
            .respond_with(ResponseTemplate::new(status).set_body_json(body.clone()))
            .mount(&platform)
            .await;
        assert_eq!(
            verifier(&platform)
                .check_credit(person, org, PendingUsage::default(), CheckPurpose::Ai)
                .await,
            expected,
            "{status} {body}"
        );
    }
    // Nothing listening: refused, never allowed. (A dropped MockServer goes
    // back to wiremock's pool and keeps answering, so use a freed port.)
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let mut unreachable =
        HttpPlatformMemberVerifier::new("https://platform.example", KEY.to_string()).unwrap();
    unreachable.origin = Url::parse(&format!("http://127.0.0.1:{port}")).unwrap();
    assert_eq!(
        unreachable
            .check_credit(person, org, PendingUsage::default(), CheckPurpose::Ai)
            .await,
        Err(BridgeError::Unavailable)
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn batches_take_only_linked_counted_settled_usage_once(pool: PgPool) {
    seed(&pool).await;
    // Charged: counted, linked user, old enough. 1000 + 1235 + 1 micros.
    usage(&pool, 1, LINKED, Some(0.001), true, 60.0).await;
    usage(&pool, 2, LINKED, Some(0.0012345), true, 60.0).await;
    usage(&pool, 3, LINKED, Some(0.000_000_4), true, 60.0).await;
    // Not charged: background (uncounted), too recent, an unlinked teammate,
    // a linked user on an unlinked team, an outsider.
    usage(&pool, 4, LINKED, Some(5.0), false, 60.0).await;
    // Written "in the future", so it stays too recent however slow the run.
    usage(&pool, 5, LINKED, Some(5.0), true, -3600.0).await;
    usage(&pool, 6, TEAMMATE_UNLINKED, Some(5.0), true, 60.0).await;
    usage(&pool, 7, TEAMLESS, Some(5.0), true, 60.0).await;
    usage(&pool, 8, OUTSIDER, Some(5.0), true, 60.0).await;

    let batches = PgChargeBatches::new(pool.clone());
    assert_eq!(batches.close_batches(None).await.unwrap(), 1);
    let pending = batches.uncharged().await.unwrap();
    assert_eq!(pending.len(), 1);
    let batch = &pending[0];
    assert_eq!(batch.org.as_uuid(), ORG);
    assert_eq!(batch.cost_micros, 2236);
    assert_eq!(batch.calls, 3);
    for row in [1, 2, 3] {
        assert_eq!(batch_of(&pool, row).await, Some(batch.id));
    }
    for row in [4, 5, 6, 7, 8] {
        assert_eq!(batch_of(&pool, row).await, None);
    }

    // A second pass over the same rows creates nothing.
    assert_eq!(batches.close_batches(None).await.unwrap(), 0);
    assert_eq!(batches.uncharged().await.unwrap().len(), 1);

    // Posting: the platform sees the batch id and integer strings; success
    // records the charge, after which the batch is never posted again.
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/charges"))
        .and(header("x-amalgament-bridge-key", KEY))
        .and(body_json(serde_json::json!({
            "orgId": ORG,
            "product": "macro",
            "batchId": batch.id.to_string(),
            "providerCostMicros": "2236",
            "calls": "3",
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "chargedMinor": "1", "replayed": false })),
        )
        .expect(1)
        .mount(&platform)
        .await;
    let report = charge_usage(&batches, &verifier(&platform)).await.unwrap();
    assert_eq!((report.created, report.charged, report.failed), (0, 1, 0));
    let charged_minor: Option<i64> =
        sqlx::query_scalar("SELECT charged_minor FROM amalgament_ai_charge_batch WHERE id = $1")
            .bind(batch.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(charged_minor, Some(1));
    let report = charge_usage(&batches, &verifier(&platform)).await.unwrap();
    assert_eq!((report.created, report.charged, report.failed), (0, 0, 0));
    platform.verify().await;
}

/// A prepaid platform refuses unfunded AI usage in a batch: that batch is
/// reported every pass (never charged, never silently retried), while the
/// agent actions, batched apart, are charged once each, including those
/// recorded after the refusal.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_prepaid_refused_ai_batch_never_blocks_actions(pool: PgPool) {
    seed(&pool).await;
    usage(&pool, 1, LINKED, Some(0.25), true, 60.0).await;
    agent_action(&pool, 3, 0, 60.0).await;
    let batches = PgChargeBatches::new(pool.clone());
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/charges"))
        .and(wiremock::matchers::body_partial_json(
            serde_json::json!({ "providerCostMicros": "250000" }),
        ))
        .respond_with(ResponseTemplate::new(409).set_body_json(serde_json::json!({
            "error": { "code": "prepaid_ai_in_batch", "message": "refused" },
            "requestId": "r",
        })))
        .expect(2)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/charges"))
        .and(wiremock::matchers::body_partial_json(
            serde_json::json!({ "providerCostMicros": "0", "calls": "0" }),
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "chargedMinor": "13", "replayed": false })),
        )
        .expect(2)
        .mount(&platform)
        .await;

    let report = charge_usage(&batches, &verifier(&platform)).await.unwrap();
    assert_eq!(
        (
            report.created,
            report.charged,
            report.failed,
            report.unfunded_ai
        ),
        (2, 1, 1, 1)
    );
    // An action recorded after the refusal is charged on the next pass; the
    // first action batch is never charged again.
    agent_action(&pool, 2, 0, 60.0).await;
    let report = charge_usage(&batches, &verifier(&platform)).await.unwrap();
    assert_eq!(
        (
            report.created,
            report.charged,
            report.failed,
            report.unfunded_ai
        ),
        (1, 1, 1, 1)
    );
    let ai_batch = batch_of(&pool, 1).await.unwrap();
    let charged: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT charged_at FROM amalgament_ai_charge_batch WHERE id = $1")
            .bind(ai_batch)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        charged.is_none(),
        "unfunded AI usage is never marked charged"
    );
    assert_eq!(
        batches.batch_models(ai_batch).await.unwrap(),
        [("claude-opus-5-5".to_owned(), 1, 250_000)]
            .into_iter()
            .collect::<Vec<_>>()
    );
    platform.verify().await;
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_refused_charge_stays_uncharged_for_the_next_pass(pool: PgPool) {
    seed(&pool).await;
    usage(&pool, 1, LINKED, Some(0.25), true, 60.0).await;
    let batches = PgChargeBatches::new(pool.clone());
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/charges"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&platform)
        .await;
    let report = charge_usage(&batches, &verifier(&platform)).await.unwrap();
    assert_eq!((report.created, report.charged, report.failed), (1, 0, 1));
    let pending = batches.uncharged().await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].cost_micros, 250_000);
}

async fn chat_call(
    pool: &PgPool,
    id: u128,
    request: Option<u128>,
    model: &str,
    total: f32,
    age_seconds: f64,
) {
    sqlx::query(
        r#"INSERT INTO ai_usage (id, feature, user_id, model, input_tokens, output_tokens, cache_read_input_tokens, total, count_usage, created_at, request_id)
           VALUES ($1, 'chat', $2, $3, 100, 20, 900, $4, TRUE, NOW() - make_interval(secs => $5), $6)"#,
    )
    .bind(Uuid::from_u128(id))
    .bind(LINKED)
    .bind(model)
    .bind(total)
    .bind(age_seconds)
    .bind(request.map(Uuid::from_u128))
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_chat_message_waits_until_quiet_and_is_one_line(pool: PgPool) {
    seed(&pool).await;
    // Message A: two standard calls, quiet for 5 minutes.
    chat_call(
        &pool,
        1,
        Some(0xa),
        "claude-haiku-4-5-20251001",
        0.01,
        300.0,
    )
    .await;
    chat_call(&pool, 2, Some(0xa), "claude-haiku-4-5", 0.02, 300.0).await;
    // Message B: one call on a premium model.
    chat_call(&pool, 3, Some(0xb), "claude-opus-5-5", 0.1, 300.0).await;
    // Calls outside any chat message: one shared premium line.
    usage(&pool, 6, LINKED, Some(0.001), true, 300.0).await;
    usage(&pool, 7, LINKED, Some(0.002), true, 300.0).await;
    // Message C: an old call, but the message wrote again a minute ago, so
    // none of it is batched yet.
    chat_call(&pool, 4, Some(0xc), "claude-haiku-4-5", 0.01, 300.0).await;
    chat_call(&pool, 5, Some(0xc), "claude-haiku-4-5", 0.01, 60.0).await;

    let batches =
        PgChargeBatches::with_standard_models(pool.clone(), vec!["claude-haiku-4-5".into()]);
    assert_eq!(batches.close_batches(None).await.unwrap(), 1);
    for row in [4, 5] {
        assert_eq!(batch_of(&pool, row).await, None);
    }
    let pending = batches.uncharged().await.unwrap();
    assert_eq!(pending.len(), 1);
    let batch = &pending[0];
    assert_eq!(batch.calls, 5);
    assert_eq!(batch.cost_micros, 133_000);
    assert_eq!(
        batch.lines,
        vec![
            ChargeLine {
                tier: ChargeTier::Standard,
                input_tokens: 200,
                cached_input_tokens: 1_800,
                output_tokens: 40,
                cost_micros: 30_000,
            },
            ChargeLine {
                tier: ChargeTier::Premium,
                input_tokens: 100,
                cached_input_tokens: 900,
                output_tokens: 20,
                cost_micros: 100_000,
            },
            ChargeLine {
                tier: ChargeTier::Premium,
                input_tokens: 20,
                cached_input_tokens: 0,
                output_tokens: 20,
                cost_micros: 3_000,
            },
        ]
    );
}

/// Record a prepaid platform hold for run `message`, as the funding adapter
/// does before the provider runs.
async fn prepaid_hold(pool: &PgPool, message: u128) {
    let rate = Uuid::now_v7();
    let invocation = Uuid::now_v7();
    sqlx::query(
        r#"INSERT INTO ai_financial_rate (version, provider, model, effective_at, valid_until, publication)
           VALUES ($1, 'anthropic', 'claude-haiku-4-5', NOW() - interval '1 day', NOW() + interval '1 day', '{}')"#,
    )
    .bind(rate)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO ai_financial_invocation (invocation_id, rate_version, occurred_at, request)
           VALUES ($1, $2, NOW(), '{}')"#,
    )
    .bind(invocation)
    .bind(rate)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO ai_platform_attempt_funding
           (invocation_id, run_id, organization_id, reservation_id, amount_minor,
            maximum_public_usage, max_provider_cost_micros, max_tokens)
           VALUES ($1, $2, $3, $4, 1, 1, 1, 1)"#,
    )
    .bind(invocation)
    .bind(Uuid::from_u128(message))
    .bind(ORG)
    .bind(Uuid::now_v7())
    .execute(pool)
    .await
    .unwrap();
}

/// An unbilled staff attempt is recorded with its staff marker and no
/// platform hold; the charge batches skip its message the same way.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_unbilled_staff_attempt_is_left_out_of_charge_batches(pool: PgPool) {
    seed(&pool).await;
    prepaid_hold(&pool, 0xb).await;
    let rate = Uuid::now_v7();
    let invocation = Uuid::now_v7();
    sqlx::query(
        r#"INSERT INTO ai_financial_rate (version, provider, model, effective_at, valid_until, publication)
           VALUES ($1, 'anthropic', 'claude-haiku-4-5', NOW() - interval '1 day', NOW() + interval '1 day', '{}')"#,
    )
    .bind(rate)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO ai_financial_invocation (invocation_id, rate_version, occurred_at, request)
           VALUES ($1, $2, NOW(), '{}')"#,
    )
    .bind(invocation)
    .bind(rate)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO ai_platform_attempt_funding
           (invocation_id, run_id, organization_id, reservation_id, amount_minor,
            maximum_public_usage, max_provider_cost_micros, max_tokens,
            staff_platform_user_id, staff_day)
           VALUES ($1, $2, $3, $4, 0, 1, 1, 1, $5, CURRENT_DATE)"#,
    )
    .bind(invocation)
    .bind(Uuid::from_u128(0xa))
    .bind(ORG)
    .bind(Uuid::now_v7())
    .bind(LINKED_PLATFORM_USER)
    .execute(&pool)
    .await
    .unwrap();
    chat_call(&pool, 1, Some(0xa), "claude-haiku-4-5", 0.5, 300.0).await;
    chat_call(&pool, 2, Some(0xc), "claude-haiku-4-5", 0.02, 300.0).await;

    let batches = PgChargeBatches::new(pool.clone());
    assert_eq!(batches.close_batches(None).await.unwrap(), 1);
    assert_eq!(batch_of(&pool, 1).await, None);
    assert!(batch_of(&pool, 2).await.is_some());
    // A zero hold without the staff marker, or a staff hold with an amount,
    // is refused by the table.
    for (amount, staff) in [(0_i64, None), (1, Some(LINKED_PLATFORM_USER))] {
        let invocation = Uuid::now_v7();
        sqlx::query(
            r#"INSERT INTO ai_financial_invocation (invocation_id, rate_version, occurred_at, request)
               VALUES ($1, $2, NOW(), '{}')"#,
        )
        .bind(invocation)
        .bind(rate)
        .execute(&pool)
        .await
        .unwrap();
        assert!(
            sqlx::query(
                r#"INSERT INTO ai_platform_attempt_funding
                   (invocation_id, run_id, organization_id, reservation_id, amount_minor,
                    maximum_public_usage, max_provider_cost_micros, max_tokens,
                    staff_platform_user_id, staff_day)
                   VALUES ($1, $2, $3, $4, $5, 1, 1, 1, $6, CASE WHEN $6::uuid IS NULL THEN NULL ELSE CURRENT_DATE END)"#,
            )
            .bind(invocation)
            .bind(Uuid::now_v7())
            .bind(ORG)
            .bind(Uuid::now_v7())
            .bind(amount)
            .bind(staff)
            .execute(&pool)
            .await
            .is_err()
        );
    }
}

/// Settled prepaid AI is staff cost (alert and admission count it); held
/// prepaid AI is not cost yet, but no outside call may take its room.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn prepaid_staff_ai_counts_toward_the_day_and_its_holds_toward_the_cap(pool: PgPool) {
    seed(&pool).await;
    let links = PgTeamMemberLinks::new(pool.clone());
    let person = PlatformUserId::new(LINKED_PLATFORM_USER).unwrap();
    let day = chrono::Utc::now().date_naive();
    usage(&pool, 1, LINKED, Some(1.0), true, 60.0).await;
    sqlx::query(
        r#"INSERT INTO amalgament_staff_cost_day
           (platform_user_id, day, outside_micros, prepaid_ai_micros, pending_ai_micros)
           VALUES ($1, $2, 1000000, 2000000, 4000000)"#,
    )
    .bind(LINKED_PLATFORM_USER)
    .bind(day)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        links.staff_cost_today(person, day).await.unwrap(),
        4_000_000
    );
    // $4 spent and $4 held: $2 more fits a $10 cap, $2.000001 does not.
    assert!(
        !links
            .take_staff_outside_cost(person, day, 2_000_001, 10_000_000)
            .await
            .unwrap()
    );
    assert!(
        links
            .take_staff_outside_cost(person, day, 2_000_000, 10_000_000)
            .await
            .unwrap()
    );
}

/// A staff day is a UTC day whatever the database session's TimeZone: usage
/// just before midnight UTC lands on that day, usage just after on the next,
/// for both the day's cost and the cap check.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_staff_day_is_a_utc_day_in_any_session_time_zone(pool: PgPool) {
    seed(&pool).await;
    for (id, at) in [
        (1_u128, "2026-11-14 23:30:00+00"),
        (2, "2026-11-15 00:30:00+00"),
    ] {
        sqlx::query(
            r#"INSERT INTO ai_usage (id, feature, user_id, model, input_tokens, output_tokens, total, count_usage, created_at)
               VALUES ($1, 'chat', $2, 'claude-opus-5-5', 10, 10, $3, TRUE, $4::timestamptz)"#,
        )
        .bind(Uuid::from_u128(id))
        .bind(LINKED)
        .bind(if id == 1 { 1.0_f32 } else { 2.0_f32 })
        .bind(at)
        .execute(&pool)
        .await
        .unwrap();
    }
    // Every connection of this pool runs in Denver time (UTC-7 in November),
    // where a bare-date bound would take both rows into the 14th.
    let denver = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET TIME ZONE 'America/Denver'")
                    .execute(conn)
                    .await
                    .map(|_| ())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let zone: String = sqlx::query_scalar("SHOW TimeZone")
        .fetch_one(&denver)
        .await
        .unwrap();
    assert_eq!(zone, "America/Denver");
    let links = PgTeamMemberLinks::new(denver.clone());
    let person = PlatformUserId::new(LINKED_PLATFORM_USER).unwrap();
    let the_14th = chrono::NaiveDate::from_ymd_opt(2026, 11, 14).unwrap();
    let the_15th = chrono::NaiveDate::from_ymd_opt(2026, 11, 15).unwrap();
    assert_eq!(
        links.staff_cost_today(person, the_14th).await.unwrap(),
        1_000_000
    );
    assert_eq!(
        links.staff_cost_today(person, the_15th).await.unwrap(),
        2_000_000
    );
    // The cap check bounds the day the same way: $1 spent on the 14th
    // leaves exactly $1 under a $2 cap.
    assert!(
        !links
            .take_staff_outside_cost(person, the_14th, 1_000_001, 2_000_000)
            .await
            .unwrap()
    );
    assert!(
        links
            .take_staff_outside_cost(person, the_14th, 1_000_000, 2_000_000)
            .await
            .unwrap()
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_prepaid_message_is_left_to_its_settlement(pool: PgPool) {
    seed(&pool).await;
    // Message A was funded by platform holds; its settlement charges it.
    prepaid_hold(&pool, 0xa).await;
    chat_call(&pool, 1, Some(0xa), "claude-haiku-4-5", 0.5, 300.0).await;
    // Message B ran without holds and is charged by the batch.
    chat_call(&pool, 2, Some(0xb), "claude-haiku-4-5", 0.02, 300.0).await;

    let batches = PgChargeBatches::new(pool.clone());
    assert_eq!(batches.close_batches(None).await.unwrap(), 1);
    assert_eq!(batches.close_batches(None).await.unwrap(), 0);
    assert_eq!(batch_of(&pool, 1).await, None);
    assert!(batch_of(&pool, 2).await.is_some());
    let pending = batches.uncharged().await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].calls, 1);
    assert_eq!(pending[0].cost_micros, 20_000);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn unpriced_usage_waits_out_of_batches_with_its_whole_message(pool: PgPool) {
    seed(&pool).await;
    // Message A: one priced call and one unpriced call (no total).
    chat_call(&pool, 1, Some(0xa), "claude-haiku-4-5", 0.01, 300.0).await;
    sqlx::query(
        r#"INSERT INTO ai_usage (id, feature, user_id, model, input_tokens, output_tokens, total, count_usage, created_at, request_id)
           VALUES ($1, 'chat', $2, 'openrouter/vendor/unpriced', 50, 5, NULL, TRUE, NOW() - interval '300 seconds', $3)"#,
    )
    .bind(Uuid::from_u128(2))
    .bind(LINKED)
    .bind(Uuid::from_u128(0xa))
    .execute(&pool)
    .await
    .unwrap();
    // Outside any message: one unpriced, one priced.
    usage(&pool, 3, LINKED, None, true, 300.0).await;
    usage(&pool, 4, LINKED, Some(0.002), true, 300.0).await;
    // Message B: priced only.
    chat_call(&pool, 5, Some(0xb), "claude-haiku-4-5", 0.01, 300.0).await;

    let batches =
        PgChargeBatches::with_standard_models(pool.clone(), vec!["claude-haiku-4-5".into()]);
    assert_eq!(batches.close_batches(None).await.unwrap(), 1);
    for row in [1, 2, 3] {
        assert_eq!(batch_of(&pool, row).await, None, "row {row}");
    }
    let pending = batches.uncharged().await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].calls, 2);
    assert_eq!(pending[0].cost_micros, 12_000);
    for row in [4, 5] {
        assert_eq!(batch_of(&pool, row).await, Some(pending[0].id), "row {row}");
    }

    // Once priced, the whole message is batched together.
    sqlx::query("UPDATE ai_usage SET total = 0.003 WHERE id = $1")
        .bind(Uuid::from_u128(2))
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(batches.close_batches(None).await.unwrap(), 1);
    let first = batch_of(&pool, 1).await;
    assert!(first.is_some());
    assert_eq!(batch_of(&pool, 2).await, first);
    // Still unpriced: never charged as zero.
    assert_eq!(batch_of(&pool, 3).await, None);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn without_per_message_lines_a_batch_charges_at_once_and_carries_none(pool: PgPool) {
    seed(&pool).await;
    // A message still being written: batched straight away when lines are off.
    chat_call(&pool, 1, Some(0xa), "claude-haiku-4-5", 0.01, 60.0).await;
    let batches = PgChargeBatches::new(pool.clone());
    assert_eq!(batches.close_batches(None).await.unwrap(), 1);
    let pending = batches.uncharged().await.unwrap();
    assert_eq!(pending.len(), 1);
    assert!(pending[0].lines.is_empty());
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn many_messages_are_split_into_batches_that_carry_their_lines(pool: PgPool) {
    seed(&pool).await;
    // 301 quiet chat messages, one call each.
    sqlx::query(
        r#"INSERT INTO ai_usage (id, feature, user_id, model, input_tokens, output_tokens, total, count_usage, created_at, request_id)
           SELECT gen_random_uuid(), 'chat', $1, 'claude-haiku-4-5', 1, 1, 0.000001, TRUE, NOW() - interval '300 seconds', gen_random_uuid()
           FROM generate_series(1, 301)"#,
    )
    .bind(LINKED)
    .execute(&pool)
    .await
    .unwrap();
    let batches =
        PgChargeBatches::with_standard_models(pool.clone(), vec!["claude-haiku-4-5".into()]);
    // Split by message: 250 in the first batch, the other 51 in the next,
    // each small enough to carry its lines.
    assert_eq!(batches.close_batches(None).await.unwrap(), 1);
    assert_eq!(batches.close_batches(None).await.unwrap(), 1);
    let pending = batches.uncharged().await.unwrap();
    let mut calls: Vec<i64> = pending.iter().map(|b| b.calls).collect();
    calls.sort_unstable();
    assert_eq!(calls, [51, 250]);
    assert!(pending.iter().all(|b| !b.lines.is_empty()));
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn credit_check_sends_usage_not_yet_charged(pool: PgPool) {
    seed(&pool).await;
    // Batched but not yet accepted: 1 cent, one message.
    chat_call(&pool, 1, Some(0xa), "claude-haiku-4-5", 0.01, 60.0).await;
    let batches = PgChargeBatches::new(pool.clone());
    assert_eq!(batches.close_batches(None).await.unwrap(), 1);
    let batch = batches.uncharged().await.unwrap()[0].id;
    // Not batched yet: a 2-cent message and a call outside any message.
    chat_call(&pool, 2, Some(0xb), "claude-haiku-4-5", 0.02, 0.0).await;
    usage(&pool, 3, LINKED, Some(0.003), true, 0.0).await;
    // Never pending: background usage and someone outside the organization.
    usage(&pool, 4, LINKED, Some(5.0), false, 0.0).await;
    usage(&pool, 5, OUTSIDER, Some(5.0), true, 0.0).await;
    // A prepaid message is already held on the platform, never pending twice.
    prepaid_hold(&pool, 0xe).await;
    chat_call(&pool, 9, Some(0xe), "claude-haiku-4-5", 0.5, 0.0).await;
    // Held out of charges: a fresh unpriced message still counts as
    // pending (5,500 tokens, one message, no cost)...
    // ...but a message held for over a day does not, priced calls included.
    for (id, request, total, age) in [
        (6u128, 0xcu128, None, "0 seconds"),
        (7, 0xd, None, "25 hours"),
        (8, 0xd, Some(0.004f32), "25 hours"),
    ] {
        sqlx::query(
            r#"INSERT INTO ai_usage (id, feature, user_id, model, input_tokens, output_tokens, total, count_usage, created_at, request_id)
               VALUES ($1, 'chat', $2, 'openrouter/vendor/unpriced', 5000, 500, $3, TRUE, NOW() - $4::interval, $5)"#,
        )
        .bind(Uuid::from_u128(id))
        .bind(LINKED)
        .bind(total)
        .bind(age)
        .bind(Uuid::from_u128(request))
        .execute(&pool)
        .await
        .unwrap();
    }

    let platform = MockServer::start().await;
    // chat_call rows are 100 + 900 cached + 20 output = 1,020 tokens each;
    // the call outside a message is a chat row of 20.
    for (cost, messages, tokens) in [("33000", "3", "7560"), ("23000", "2", "6540")] {
        Mock::given(method("POST"))
            .and(path("/api/v1/bridge/credits/check"))
            .and(body_json(serde_json::json!({
                "orgId": ORG,
                "userId": LINKED_PLATFORM_USER,
                "pendingCostMicros": cost,
                "pendingMessages": messages,
                "pendingTokens": tokens,
                "pendingActions": { "writes": "0", "bulkUnits": "0", "importUnits": "0" },
            })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "allowed": true })),
            )
            .expect(1)
            .mount(&platform)
            .await;
    }
    let bridge = TeamBridge::new(verifier(&platform), PgTeamMemberLinks::new(pool.clone()));
    assert_eq!(
        bridge
            .credit_check(&user(LINKED), 100_000_000)
            .await
            .unwrap(),
        PlatformCreditCheck::Allowed
    );
    // Once the platform accepts the batch, only the unbatched usage is pending.
    batches.mark_charged(batch, 2).await.unwrap();
    assert_eq!(
        bridge
            .credit_check(&user(LINKED), 100_000_000)
            .await
            .unwrap(),
        PlatformCreditCheck::Allowed
    );
    platform.verify().await;
}

async fn agent_action(pool: &PgPool, writes: i64, imports: i64, age_seconds: f64) {
    sqlx::query(
        r#"INSERT INTO amalgament_agent_action (id, platform_org_id, macro_user_id, tool, writes, import_units, created_at, settled_at)
           VALUES (gen_random_uuid(), $1, $2, 'CreateDocument', $3, $4, NOW() - make_interval(secs => $5), NOW())"#,
    )
    .bind(ORG)
    .bind(LINKED)
    .bind(writes)
    .bind(imports)
    .bind(age_seconds)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn charged_agent_actions_are_batched_posted_and_pending(pool: PgPool) {
    seed(&pool).await;
    agent_action(&pool, 3, 0, 60.0).await;
    agent_action(&pool, 0, 1, 60.0).await;
    let batches = PgChargeBatches::new(pool.clone());
    assert_eq!(batches.close_batches(None).await.unwrap(), 1);
    let batch = batches.uncharged().await.unwrap().remove(0);
    assert_eq!(batch.cost_micros, 0);
    // Stored with its action count as calls (the table requires calls > 0,
    // so the row was written), sent with none: a prepaid platform refuses a
    // batch carrying AI calls.
    assert_eq!(batch.calls, 2);
    assert_eq!(batch.sent_calls(), 0);
    assert_eq!(
        batch.actions,
        ActionUnits {
            writes: 3,
            bulk_units: 0,
            import_units: 1,
            outside_calls: 0,
            outside_premium_calls: 0,
        }
    );

    // Pending until the platform accepts the batch, plus a newer action.
    agent_action(&pool, 2, 0, 0.0).await;
    let pending = PgTeamMemberLinks::new(pool.clone())
        .pending_usage(PlatformOrgId::new(ORG).unwrap())
        .await
        .unwrap();
    assert_eq!(
        pending.actions,
        ActionUnits {
            writes: 5,
            bulk_units: 0,
            import_units: 1,
            outside_calls: 0,
            outside_premium_calls: 0,
        }
    );

    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/charges"))
        .and(body_json(serde_json::json!({
            "orgId": ORG,
            "product": "macro",
            "batchId": batch.id.to_string(),
            "providerCostMicros": "0",
            "calls": "0",
            "actions": { "writes": "3", "bulkUnits": "0", "importUnits": "1" },
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "chargedMinor": "13", "replayed": false })),
        )
        .expect(1)
        .mount(&platform)
        .await;
    assert_eq!(verifier(&platform).charge_batch(&batch).await.unwrap(), 13);
    platform.verify().await;
}

/// AI usage and agent actions pending together close as two batches, never
/// one: the AI batch as before, the action batch sending no AI calls.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_mixed_pass_batches_ai_usage_and_actions_apart(pool: PgPool) {
    seed(&pool).await;
    usage(&pool, 1, LINKED, Some(0.001), true, 60.0).await;
    agent_action(&pool, 3, 0, 60.0).await;
    agent_action(&pool, 0, 1, 60.0).await;
    let batches = PgChargeBatches::new(pool.clone());
    assert_eq!(batches.close_batches(None).await.unwrap(), 2);
    let pending = batches.uncharged().await.unwrap();
    assert_eq!(pending.len(), 2);
    let ai = pending
        .iter()
        .find(|batch| batch.actions.is_empty())
        .unwrap();
    assert_eq!((ai.cost_micros, ai.calls, ai.sent_calls()), (1000, 1, 1));
    assert_eq!(batch_of(&pool, 1).await, Some(ai.id));
    let actions = pending
        .iter()
        .find(|batch| !batch.actions.is_empty())
        .unwrap();
    assert_eq!(
        (actions.cost_micros, actions.calls, actions.sent_calls()),
        (0, 2, 0)
    );
    assert_eq!(
        (actions.actions.writes, actions.actions.import_units),
        (3, 1)
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_open_action_is_never_batched_until_its_tool_succeeds(pool: PgPool) {
    use crate::domain::amalgament::agent_actions::AgentActionLedger;
    seed(&pool).await;
    let ledger = crate::outbound::amalgament::PgAgentActionLedger::new(pool.clone());
    let user = MacroUserIdStr::parse_from_str(LINKED).unwrap().into_owned();
    let units = ActionUnits {
        writes: 1,
        bulk_units: 0,
        import_units: 0,
        outside_calls: 0,
        outside_premium_calls: 0,
    };
    let action = ledger
        .record(
            PlatformOrgId::new(ORG).unwrap(),
            &user,
            "CreateDocument",
            units,
            false,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE amalgament_agent_action SET created_at = NOW() - interval '60 seconds'")
        .execute(&pool)
        .await
        .unwrap();
    let batches = PgChargeBatches::new(pool.clone());
    // A long-running tool: the charge pass leaves its action alone.
    assert_eq!(batches.close_batches(None).await.unwrap(), 0);
    // The tool fails after the pass: nothing was charged and it is gone.
    assert!(ledger.finish(action, &user, false).await.unwrap());
    // Another action whose tool succeeds is batched on the next pass.
    let ok = ledger
        .record(
            PlatformOrgId::new(ORG).unwrap(),
            &user,
            "CreateDocument",
            units,
            false,
        )
        .await
        .unwrap();
    assert!(ledger.finish(ok, &user, true).await.unwrap());
    sqlx::query("UPDATE amalgament_agent_action SET created_at = NOW() - interval '60 seconds'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(batches.close_batches(None).await.unwrap(), 1);
    assert_eq!(batches.uncharged().await.unwrap()[0].actions.writes, 1);
}

/// Allows a check only while at most `max_writes` agent writes are pending.
struct CappedCredits {
    max_writes: i64,
}

impl crate::domain::amalgament::PlatformMemberVerifier for CappedCredits {
    async fn verify_current(
        &self,
        _assertion: &str,
        _requested_org: Uuid,
    ) -> Result<Option<crate::domain::amalgament::CurrentPlatformMember>, BridgeError> {
        Ok(None)
    }
    async fn current_role(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
    ) -> Result<Option<macro_auth::amalgament::PlatformRole>, BridgeError> {
        Ok(None)
    }
}

impl PlatformCredits for CappedCredits {
    async fn check_credit(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
        pending: PendingUsage,
        _purpose: crate::domain::amalgament::credits::CheckPurpose,
    ) -> Result<CreditDecision, BridgeError> {
        Ok(if pending.actions.writes <= self.max_writes {
            CreditDecision::Allowed
        } else {
            CreditDecision::Denied(PlatformCreditDenial::NoCredit)
        })
    }
    async fn charge_batch(&self, _batch: &ChargeBatch) -> Result<i64, ChargeFailure> {
        Ok(0)
    }
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn concurrent_admissions_past_the_allowance_never_overrun_the_balance(pool: PgPool) {
    use crate::domain::amalgament::agent_actions::{ActionRequest, AgentActionAdmission};
    seed(&pool).await;
    let bridge = std::sync::Arc::new(TeamBridge::new(
        CappedCredits { max_writes: 3 },
        PgTeamMemberLinks::new(pool.clone()),
    ));
    let ledger = std::sync::Arc::new(crate::outbound::amalgament::PgAgentActionLedger::new(
        pool.clone(),
    ));
    let mut tasks = Vec::new();
    for _ in 0..12 {
        let (bridge, ledger) = (bridge.clone(), ledger.clone());
        tasks.push(tokio::spawn(async move {
            let request = ActionRequest {
                writes: 1,
                ..Default::default()
            };
            bridge
                .admit_agent_action(&*ledger, &user(LINKED), "CreateDocument", request, 0)
                .await
                .unwrap()
        }));
    }
    let mut allowed = 0;
    for task in tasks {
        if matches!(
            task.await.unwrap(),
            AgentActionAdmission::Allowed { action: Some(_) }
        ) {
            allowed += 1;
        }
    }
    // Never past the balance. Under this much contention it may refuse some
    // admissions that would have fit (each counts every open one).
    assert!(
        allowed <= 3,
        "{allowed} admitted past a balance that covers 3"
    );
    let open: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM amalgament_agent_action")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(open, allowed, "refused admissions leave no rows");
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_held_batch_goes_to_the_back_so_newer_batches_are_posted(pool: PgPool) {
    seed(&pool).await;
    usage(&pool, 1, LINKED, Some(0.01), true, 120.0).await;
    let batches = PgChargeBatches::new(pool.clone());
    assert_eq!(batches.close_batches(None).await.unwrap(), 1);
    let held = batches.uncharged().await.unwrap()[0].id;
    batches.mark_attempted(held, true).await.unwrap();
    usage(&pool, 2, LINKED, Some(0.01), true, 60.0).await;
    assert_eq!(batches.close_batches(None).await.unwrap(), 1);
    let order: Vec<Uuid> = batches
        .uncharged()
        .await
        .unwrap()
        .iter()
        .map(|b| b.id)
        .collect();
    assert_eq!(order.len(), 2);
    assert_ne!(order[0], held, "the newer, never-tried batch comes first");
    assert_eq!(order[1], held);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn failed_posts_are_counted_and_the_batch_is_kept(pool: PgPool) {
    seed(&pool).await;
    usage(&pool, 1, LINKED, Some(0.01), true, 120.0).await;
    let batches = PgChargeBatches::new(pool.clone());
    assert_eq!(batches.close_batches(None).await.unwrap(), 1);
    let batch = batches.uncharged().await.unwrap()[0].id;
    // Outages do not count toward stuck; refusals do.
    for _ in 0..5 {
        batches.mark_attempted(batch, false).await.unwrap();
    }
    for _ in 0..61 {
        batches.mark_attempted(batch, true).await.unwrap();
    }
    let attempts: i32 =
        sqlx::query_scalar("SELECT failed_attempts FROM amalgament_ai_charge_batch WHERE id = $1")
            .bind(batch)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(attempts, 61);
    // Still posted: stuck is visible, never dropped.
    assert_eq!(batches.uncharged().await.unwrap()[0].id, batch);
}

#[test]
fn only_repeated_refusals_make_a_batch_stuck() {
    assert!(!is_stuck(true, STUCK_AFTER_ATTEMPTS - 1));
    assert!(is_stuck(true, STUCK_AFTER_ATTEMPTS));
    assert!(
        !is_stuck(false, STUCK_AFTER_ATTEMPTS * 10),
        "an outage is never the batch's fault"
    );
}

#[tokio::test]
async fn a_held_or_malformed_batch_is_refused_and_an_outage_is_unavailable() {
    let platform = MockServer::start().await;
    let batch = ChargeBatch {
        id: Uuid::from_u128(9),
        org: PlatformOrgId::new(ORG).unwrap(),
        cost_micros: 1,
        calls: 1,
        actions: ActionUnits::default(),
        lines: Vec::new(),
    };
    for (status, expected) in [
        (423, ChargeFailure::Refused),
        (422, ChargeFailure::Refused),
        (503, ChargeFailure::Unavailable),
    ] {
        platform.reset().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/bridge/credits/charges"))
            .respond_with(ResponseTemplate::new(status))
            .mount(&platform)
            .await;
        assert_eq!(
            verifier(&platform).charge_batch(&batch).await,
            Err(expected),
            "{status}"
        );
    }
}

/// Listed staff's own AI: the platform answers unbilled; the workspace holds
/// it to the staff daily cap from their real usage, and emails the operator
/// once when it passes the alert.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn listed_staff_ai_is_held_to_its_own_cap_and_alerts_once(pool: PgPool) {
    seed(&pool).await;
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/check"))
        .and(body_json(serde_json::json!({
            "orgId": ORG,
            "userId": LINKED_PLATFORM_USER,
            "purpose": "staff",
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "staff": true })),
        )
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/check"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "allowed": true, "unbilled": true })),
        )
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/unlimited/cost-alert"))
        .and(header("x-amalgament-bridge-key", KEY))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "alerted": true, "outcome": "sent" })),
        )
        .expect(1)
        .mount(&platform)
        .await;
    let bridge = TeamBridge::new(verifier(&platform), PgTeamMemberLinks::new(pool.clone()));

    usage(&pool, 1, LINKED, Some(10.0), true, 60.0).await;
    assert_eq!(
        bridge
            .credit_check(&user(LINKED), 100_000_000)
            .await
            .unwrap(),
        PlatformCreditCheck::Allowed
    );
    usage(&pool, 2, LINKED, Some(20.0), true, 60.0).await;
    // Past $25: allowed, and the operator is told once.
    for _ in 0..2 {
        assert_eq!(
            bridge
                .credit_check(&user(LINKED), 100_000_000)
                .await
                .unwrap(),
            PlatformCreditCheck::Allowed
        );
    }
    // At a lower cap, the day's staff AI stops.
    assert_eq!(
        bridge
            .credit_check(&user(LINKED), 30_000_000)
            .await
            .unwrap(),
        PlatformCreditCheck::Denied(PlatformCreditDenial::StaffLimitReached)
    );
    platform.verify().await;
}

/// Listed staff's own usage keeps its cost but never reaches a charge batch;
/// a member's usage on the same team still does.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn listed_staff_usage_never_reaches_a_charge_batch(pool: PgPool) {
    seed(&pool).await;
    usage(&pool, 1, LINKED, Some(5.0), true, 60.0).await;
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/check"))
        .and(body_json(serde_json::json!({
            "orgId": ORG,
            "userId": LINKED_PLATFORM_USER,
            "purpose": "staff",
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "staff": true })),
        )
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/charges"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&platform)
        .await;
    let batches = PgChargeBatches::new(pool.clone());

    let report = charge_usage(&batches, &verifier(&platform)).await.unwrap();

    assert_eq!(report.created, 0);
    assert_eq!(batch_of(&pool, 1).await, None);
    let unbilled: bool =
        sqlx::query_scalar("SELECT amalgament_unbilled FROM ai_usage WHERE id = $1")
            .bind(Uuid::from_u128(1))
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(unbilled);
    // The cost is still ours, and still counted.
    let links = PgTeamMemberLinks::new(pool.clone());
    assert_eq!(
        links
            .staff_cost_today(
                PlatformUserId::new(LINKED_PLATFORM_USER).unwrap(),
                chrono::Utc::now().date_naive()
            )
            .await
            .unwrap(),
        5_000_000
    );
    platform.verify().await;
}

/// An unbilled AI answer counts only for listed staff: for anyone the
/// platform does not list, it is refused as support with no budget.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_unbilled_answer_for_someone_not_listed_is_refused(pool: PgPool) {
    seed(&pool).await;
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/check"))
        .and(body_json(serde_json::json!({
            "orgId": ORG,
            "userId": LINKED_PLATFORM_USER,
            "purpose": "staff",
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "staff": false })),
        )
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/check"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "allowed": true, "unbilled": true })),
        )
        .mount(&platform)
        .await;
    let bridge = TeamBridge::new(verifier(&platform), PgTeamMemberLinks::new(pool.clone()));

    assert_eq!(
        bridge
            .credit_check(&user(LINKED), 100_000_000)
            .await
            .unwrap(),
        PlatformCreditCheck::Denied(PlatformCreditDenial::SupportNoBudget)
    );
}

/// Batches that record new usage at the moment of closing, after the staff
/// check: the gap between marking staff usage and closing.
struct UsageArrivesAtClose {
    inner: PgChargeBatches,
    pool: PgPool,
}

impl ChargeBatches for UsageArrivesAtClose {
    async fn close_batches(&self, billable: Option<&[String]>) -> Result<usize, BridgeError> {
        // Staff usage, and a member nobody asked about yet, land now.
        usage(&self.pool, 3, LINKED, Some(4.0), true, 60.0).await;
        usage(&self.pool, 4, TEAMMATE_UNLINKED, Some(1.0), true, 60.0).await;
        self.inner.close_batches(billable).await
    }
    async fn uncharged(&self) -> Result<Vec<ChargeBatch>, BridgeError> {
        self.inner.uncharged().await
    }
    async fn open_usage_people(
        &self,
    ) -> Result<Vec<(PlatformUserId, PlatformOrgId, MacroUserIdStr<'static>)>, BridgeError> {
        self.inner.open_usage_people().await
    }
    async fn mark_unbilled(&self, user: &MacroUserIdStr<'static>) -> Result<u64, BridgeError> {
        self.inner.mark_unbilled(user).await
    }
    async fn mark_charged(&self, batch: Uuid, charged_minor: i64) -> Result<(), BridgeError> {
        self.inner.mark_charged(batch, charged_minor).await
    }
    async fn mark_attempted(&self, batch: Uuid, refused: bool) -> Result<(), BridgeError> {
        self.inner.mark_attempted(batch, refused).await
    }
}

/// Usage that lands between the staff check and the close is never billed:
/// a listed staff member's new usage and an unchecked person's both wait
/// for the next pass; a member confirmed not staff is closed as before.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn usage_landing_after_the_staff_check_is_not_billed(pool: PgPool) {
    const MEMBER_PLATFORM_USER: Uuid = Uuid::from_u128(0x77777777_6666_4666_8666_777777777777);
    seed(&pool).await;
    sqlx::query(
        "INSERT INTO amalgament_user_link (platform_user_id, macro_user_id) VALUES ($1, $2)",
    )
    .bind(MEMBER_PLATFORM_USER)
    .bind(TEAMMATE_UNLINKED)
    .execute(&pool)
    .await
    .unwrap();
    usage(&pool, 1, LINKED, Some(5.0), true, 60.0).await;
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/check"))
        .and(body_json(serde_json::json!({
            "orgId": ORG,
            "userId": LINKED_PLATFORM_USER,
            "purpose": "staff",
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "staff": true })),
        )
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/charges"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&platform)
        .await;
    let batches = UsageArrivesAtClose {
        inner: PgChargeBatches::new(pool.clone()),
        pool: pool.clone(),
    };

    let report = charge_usage(&batches, &verifier(&platform)).await.unwrap();

    assert_eq!(report.created, 0);
    for id in [1, 3, 4] {
        assert_eq!(batch_of(&pool, id).await, None, "usage {id}");
    }

    // The next pass asks about both: the member is confirmed and billed,
    // the staff member's usage is marked and never batched.
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/check"))
        .and(body_json(serde_json::json!({
            "orgId": ORG,
            "userId": MEMBER_PLATFORM_USER,
            "purpose": "staff",
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "staff": false })),
        )
        .mount(&platform)
        .await;
    let plain = PgChargeBatches::new(pool.clone());
    let report = charge_usage(&plain, &verifier(&platform)).await.unwrap();
    assert_eq!(report.created, 1);
    assert_eq!(batch_of(&pool, 3).await, None);
    assert!(batch_of(&pool, 4).await.is_some());
}

/// The staff check: listed staff in their linked organization; anyone the
/// platform does not list, or anyone unlinked, is not.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn staff_check_asks_the_platform_for_linked_people_only(pool: PgPool) {
    seed(&pool).await;
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/check"))
        .and(body_json(serde_json::json!({
            "orgId": ORG,
            "userId": LINKED_PLATFORM_USER,
            "purpose": "staff",
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "staff": true })),
        )
        .expect(2)
        .mount(&platform)
        .await;
    let bridge = TeamBridge::new(verifier(&platform), PgTeamMemberLinks::new(pool.clone()));

    assert!(bridge.staff_check(&user(LINKED)).await.unwrap());
    assert_eq!(
        bridge.staff_identity(&user(LINKED)).await.unwrap(),
        PlatformUserId::new(LINKED_PLATFORM_USER)
    );
    assert_eq!(bridge.staff_identity(&user(OUTSIDER)).await.unwrap(), None);
    assert!(!bridge.staff_check(&user(OUTSIDER)).await.unwrap());
    assert!(!bridge.staff_check(&user(TEAMMATE_UNLINKED)).await.unwrap());
    platform.verify().await;
}

/// Usage marked as listed staff's own is never billed, so it never stands
/// against the organization's balance: a customer is not refused AI work
/// because of the operator's unbilled spend.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn unbilled_staff_usage_is_not_pending_against_the_organization(pool: PgPool) {
    seed(&pool).await;
    usage(&pool, 1, LINKED, Some(5.0), true, 60.0).await;
    usage(&pool, 2, LINKED, Some(2.0), true, 60.0).await;
    sqlx::query("UPDATE ai_usage SET amalgament_unbilled = TRUE WHERE id = $1")
        .bind(Uuid::from_u128(1))
        .execute(&pool)
        .await
        .unwrap();

    let pending = PgTeamMemberLinks::new(pool.clone())
        .pending_usage(PlatformOrgId::new(ORG).unwrap())
        .await
        .unwrap();

    assert_eq!(pending.cost_micros, 2_000_000, "only the billable usage");
    assert_eq!(pending.tokens, 20);
}

/// Listed staff's outside calls race for the last room under the staff daily
/// cap: the check and the count are one step, so exactly the calls that fit
/// run and the day's count never passes the cap.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn concurrent_staff_outside_calls_never_pass_the_staff_cap(pool: PgPool) {
    use crate::domain::amalgament::agent_actions::{OutsideAdmission, OutsideLimits};
    use crate::domain::amalgament::credits::STAFF_OUTSIDE_CALL_MICROS;
    use crate::outbound::amalgament::PgAgentActionLedger;

    seed(&pool).await;
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/check"))
        .and(body_json(serde_json::json!({
            "orgId": ORG,
            "userId": LINKED_PLATFORM_USER,
            "purpose": "staff",
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "staff": true })),
        )
        .mount(&platform)
        .await;
    let bridge = TeamBridge::new(verifier(&platform), PgTeamMemberLinks::new(pool.clone()));
    let ledger = PgAgentActionLedger::new(pool.clone());
    let person = user(LINKED);
    // Room for exactly five more calls today.
    let limits = OutsideLimits {
        free_per_day: 50,
        self_free_before_purchase: 10,
        daily_cap: 2_000,
        per_run_cap: 100,
        staff_cap_micros: 5 * STAFF_OUTSIDE_CALL_MICROS,
    };

    let admissions = futures::future::join_all((0..24).map(|_| {
        bridge.admit_outside_action(
            &ledger,
            &person,
            "GMAIL_SEND_EMAIL",
            None,
            false,
            false,
            limits,
        )
    }))
    .await;

    let allowed = admissions
        .iter()
        .filter(|admission| matches!(admission, Ok(OutsideAdmission::Allowed { .. })))
        .count();
    assert_eq!(allowed, 5, "{admissions:?}");
    let counted: i64 = sqlx::query_scalar(
        "SELECT outside_micros FROM amalgament_staff_cost_day WHERE platform_user_id = $1",
    )
    .bind(LINKED_PLATFORM_USER)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counted, 5 * STAFF_OUTSIDE_CALL_MICROS);
}

/// The staff cost alert's day is claimed before the send; a send that fails
/// gives the day back, so the next check sends it, and once it is sent no
/// further check sends again.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_failed_staff_cost_alert_is_sent_by_a_later_check(pool: PgPool) {
    seed(&pool).await;
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/check"))
        .and(body_json(serde_json::json!({
            "orgId": ORG,
            "userId": LINKED_PLATFORM_USER,
            "purpose": "staff",
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "staff": true })),
        )
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/credits/check"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "allowed": true, "unbilled": true })),
        )
        .mount(&platform)
        .await;
    // The first send fails; the next one goes out.
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/unlimited/cost-alert"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .with_priority(1)
        .expect(1)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/bridge/unlimited/cost-alert"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "alerted": true, "outcome": "sent" })),
        )
        .expect(1)
        .mount(&platform)
        .await;
    let bridge = TeamBridge::new(verifier(&platform), PgTeamMemberLinks::new(pool.clone()));
    usage(&pool, 1, LINKED, Some(30.0), true, 60.0).await;

    for _ in 0..3 {
        assert_eq!(
            bridge
                .credit_check(&user(LINKED), 100_000_000)
                .await
                .unwrap(),
            PlatformCreditCheck::Allowed
        );
    }
    let alerted: bool = sqlx::query_scalar(
        "SELECT alerted FROM amalgament_staff_cost_day WHERE platform_user_id = $1",
    )
    .bind(LINKED_PLATFORM_USER)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(alerted);
    platform.verify().await;
}

/// The models the unpriced alert names, read from its log events.
#[derive(Clone, Default)]
struct UnpricedAlerts(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for UnpricedAlerts {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        #[derive(Default)]
        struct Fields {
            model: Option<String>,
            alert: bool,
        }
        impl tracing::field::Visit for Fields {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                let value = format!("{value:?}");
                match field.name() {
                    "model" => self.model = Some(value),
                    "message" => self.alert = value.contains("held out of charges"),
                    _ => {}
                }
            }
        }
        let mut fields = Fields::default();
        event.record(&mut fields);
        if let (true, Some(model)) = (fields.alert, fields.model) {
            self.0.lock().unwrap().push(model);
        }
    }
}

/// Usage billed by provider credits (a web search) whose total could not be
/// priced is never charged as zero: it waits out of every batch, and the
/// unpriced alert names its model.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn unpriced_provider_credit_usage_waits_and_is_named_in_the_alert(pool: PgPool) {
    use tracing_subscriber::layer::SubscriberExt;
    seed(&pool).await;
    sqlx::query(
        r#"INSERT INTO ai_usage (id, feature, user_id, model, input_tokens, output_tokens, provider_credits, total, count_usage, created_at)
           VALUES ($1, 'chat', $2, 'vendor/unpriced-search', 0, 0, 3, NULL, TRUE, NOW() - interval '300 seconds')"#,
    )
    .bind(Uuid::from_u128(1))
    .bind(LINKED)
    .execute(&pool)
    .await
    .unwrap();

    let alerts = UnpricedAlerts::default();
    let _guard =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(alerts.clone()));
    let batches = PgChargeBatches::new(pool.clone());
    assert_eq!(batches.close_batches(None).await.unwrap(), 0);

    assert_eq!(batch_of(&pool, 1).await, None);
    assert!(batches.uncharged().await.unwrap().is_empty());
    assert_eq!(
        *alerts.0.lock().unwrap(),
        ["vendor/unpriced-search".to_owned()]
    );
}

/// A research hold asks the platform to price its message at cost; an AI
/// hold's request is unchanged and carries no pricing.
#[tokio::test]
async fn a_research_hold_asks_for_at_cost_pricing_and_an_ai_hold_does_not() {
    let org = PlatformOrgId::new(ORG).unwrap();
    let person = PlatformUserId::new(LINKED_PLATFORM_USER).unwrap();
    for pricing in [HoldPricing::AtCost, HoldPricing::Ai] {
        let platform = MockServer::start().await;
        let message_id = Uuid::now_v7();
        let attempt_id = Uuid::now_v7();
        let mut expected = serde_json::json!({
            "orgId": ORG,
            "userId": LINKED_PLATFORM_USER,
            "product": "macro",
            "messageId": message_id,
            "attemptId": attempt_id,
            "maxProviderCostMicros": "50000",
            "maxTokens": "1",
        });
        if pricing == HoldPricing::AtCost {
            expected["pricing"] = serde_json::json!("at_cost");
        }
        Mock::given(method("POST"))
            .and(path("/api/v1/bridge/credits/reserve"))
            .and(body_json(expected))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "reservationId": Uuid::now_v7(), "amountMinor": "5", "replayed": false,
            })))
            .expect(1)
            .mount(&platform)
            .await;
        assert!(
            verifier(&platform)
                .reserve_attempt(
                    person, org, message_id, attempt_id, 50_000, 1, pricing, false
                )
                .await
                .is_ok()
        );
        platform.verify().await;
    }
}
