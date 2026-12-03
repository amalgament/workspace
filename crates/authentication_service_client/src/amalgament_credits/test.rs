use super::*;
use crate::INTERNAL_AUTH_HEADER_KEY;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header, method, path},
};

async fn answer(
    status: u16,
    body: serde_json::Value,
) -> Result<PlatformCreditCheck, AuthServiceClientError> {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/check"))
        .and(header(INTERNAL_AUTH_HEADER_KEY, "internal-key"))
        .and(body_json(
            serde_json::json!({ "userId": "macro|credits@example.invalid" }),
        ))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .expect(1)
        .mount(&server)
        .await;
    let client = AuthServiceClient::new("internal-key".to_string(), server.uri());
    client
        .amalgament_credit_check("macro|credits@example.invalid")
        .await
}

#[tokio::test]
async fn reads_each_answer_of_the_check_route() {
    assert_eq!(
        answer(200, serde_json::json!({ "linked": false }))
            .await
            .unwrap(),
        PlatformCreditCheck::NotLinked
    );
    assert_eq!(
        answer(200, serde_json::json!({ "linked": true, "allowed": true }))
            .await
            .unwrap(),
        PlatformCreditCheck::Allowed
    );
    assert_eq!(
        answer(
            200,
            serde_json::json!({ "linked": true, "allowed": false, "reason": "limit_reached" })
        )
        .await
        .unwrap(),
        PlatformCreditCheck::Denied(PlatformCreditDenial::LimitReached)
    );
}

#[tokio::test]
async fn an_unreachable_platform_or_an_inconsistent_answer_is_an_error() {
    assert!(answer(503, serde_json::json!({})).await.is_err());
    // Allowed with a reason, or linked without an answer, is never read as allowed.
    assert!(
        answer(
            200,
            serde_json::json!({ "linked": true, "allowed": true, "reason": "no_credit" })
        )
        .await
        .is_err()
    );
    assert!(
        answer(200, serde_json::json!({ "linked": true }))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn reserves_one_provider_attempt_over_the_internal_route() {
    let server = MockServer::start().await;
    let message_id = uuid::Uuid::now_v7();
    let attempt_id = uuid::Uuid::now_v7();
    let reservation_id = uuid::Uuid::now_v7();
    let organization_id = uuid::Uuid::now_v7();
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/reserve"))
        .and(header(INTERNAL_AUTH_HEADER_KEY, "internal-key"))
        .and(body_json(serde_json::json!({
            "userId": "macro|credits@example.invalid",
            "messageId": message_id,
            "attemptId": attempt_id,
            "maxProviderCostMicros": "0",
            "maxTokens": "1",
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "reservationId": reservation_id,
            "organizationId": organization_id,
            "amountMinor": 5,
            "replayed": false,
        })))
        .expect(1)
        .mount(&server)
        .await;
    let client = AuthServiceClient::new("internal-key".to_owned(), server.uri());
    assert_eq!(
        client
            .amalgament_reserve_ai_attempt(
                "macro|credits@example.invalid",
                message_id,
                attempt_id,
                0,
                1,
                None,
                false,
            )
            .await
            .unwrap(),
        AiAttemptReceipt::Held(ReservedAiAttempt {
            reservation_id,
            organization_id,
            amount_minor: 5,
            replayed: false,
        })
    );
    server.verify().await;
}

/// An attempt that may run its organization into its negative cap asks
/// for it.
#[tokio::test]
async fn a_shortfall_hold_asks_for_it() {
    let server = MockServer::start().await;
    let message_id = uuid::Uuid::now_v7();
    let attempt_id = uuid::Uuid::now_v7();
    let reservation_id = uuid::Uuid::now_v7();
    let organization_id = uuid::Uuid::now_v7();
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/reserve"))
        .and(body_json(serde_json::json!({
            "userId": "macro|credits@example.invalid",
            "messageId": message_id,
            "attemptId": attempt_id,
            "maxProviderCostMicros": "9000000",
            "maxTokens": "500000",
            "allowShortfall": true,
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "reservationId": reservation_id,
            "organizationId": organization_id,
            "amountMinor": 1000,
            "replayed": false,
        })))
        .expect(1)
        .mount(&server)
        .await;
    let client = AuthServiceClient::new("internal-key".to_owned(), server.uri());
    assert_eq!(
        client
            .amalgament_reserve_ai_attempt(
                "macro|credits@example.invalid",
                message_id,
                attempt_id,
                9_000_000,
                500_000,
                None,
                true,
            )
            .await
            .unwrap(),
        AiAttemptReceipt::Held(ReservedAiAttempt {
            reservation_id,
            organization_id,
            amount_minor: 1000,
            replayed: false,
        })
    );
    server.verify().await;
}

async fn reserve_answer(
    body: serde_json::Value,
) -> Result<AiAttemptReceipt, AuthServiceClientError> {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/reserve"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .expect(1)
        .mount(&server)
        .await;
    let client = AuthServiceClient::new("internal-key".to_owned(), server.uri());
    client
        .amalgament_reserve_ai_attempt(
            "macro|credits@example.invalid",
            uuid::Uuid::now_v7(),
            uuid::Uuid::now_v7(),
            0,
            1,
            None,
            false,
        )
        .await
}

#[tokio::test]
async fn an_unbilled_answer_is_its_own_receipt_never_a_hold() {
    let organization_id = uuid::Uuid::now_v7();
    assert_eq!(
        reserve_answer(serde_json::json!({
            "unbilled": true,
            "organizationId": organization_id,
        }))
        .await
        .unwrap(),
        AiAttemptReceipt::Unbilled { organization_id }
    );
    // Unbilled alongside a hold, or a hold missing a field, is neither.
    assert!(
        reserve_answer(serde_json::json!({
            "unbilled": true,
            "organizationId": organization_id,
            "reservationId": uuid::Uuid::now_v7(),
            "amountMinor": 5,
            "replayed": false,
        }))
        .await
        .is_err()
    );
    assert!(
        reserve_answer(serde_json::json!({ "unbilled": true }))
            .await
            .is_err()
    );
    assert!(
        reserve_answer(serde_json::json!({
            "organizationId": organization_id,
            "amountMinor": 5,
            "replayed": false,
        }))
        .await
        .is_err()
    );
    assert!(
        reserve_answer(serde_json::json!({
            "unbilled": false,
            "organizationId": organization_id,
        }))
        .await
        .is_err()
    );
}

#[tokio::test]
async fn arms_a_persisted_attempt_over_the_internal_route() {
    let server = MockServer::start().await;
    let organization_id = uuid::Uuid::now_v7();
    let message_id = uuid::Uuid::now_v7();
    let attempt_id = uuid::Uuid::now_v7();
    let reservation_id = uuid::Uuid::now_v7();
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/arm"))
        .and(header(INTERNAL_AUTH_HEADER_KEY, "internal-key"))
        .and(body_json(serde_json::json!({
            "userId": "macro|credits@example.invalid",
            "organizationId": organization_id,
            "messageId": message_id,
            "attemptId": attempt_id,
            "reservationId": reservation_id,
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"armed": true})))
        .expect(1)
        .mount(&server)
        .await;
    let client = AuthServiceClient::new("internal-key".to_owned(), server.uri());
    assert!(
        client
            .amalgament_arm_ai_attempt(
                "macro|credits@example.invalid",
                organization_id,
                message_id,
                attempt_id,
                reservation_id,
            )
            .await
            .unwrap()
            .armed
    );
    server.verify().await;
}

#[tokio::test]
async fn settles_one_message_with_exact_holds_and_usage() {
    let server = MockServer::start().await;
    let organization_id = uuid::Uuid::now_v7();
    let message_id = uuid::Uuid::now_v7();
    let reservation_ids = [uuid::Uuid::now_v7(), uuid::Uuid::now_v7()];
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/settle"))
        .and(header(INTERNAL_AUTH_HEADER_KEY, "internal-key"))
        .and(body_json(serde_json::json!({
            "organizationId": organization_id,
            "messageId": message_id,
            "reservationIds": reservation_ids,
            "message": {
                "tier": "standard",
                "inputTokens": "10",
                "cachedInputTokens": "2",
                "outputTokens": "5",
                "providerCostMicros": "1300",
                "attempts": [
                    {"model": "claude-haiku-4-5", "chat": true},
                    {"model": "openrouter/anthropic/claude-haiku-4.5", "chat": true},
                ],
            },
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "chargedMinor": "1", "replayed": false,
        })))
        .expect(1)
        .mount(&server)
        .await;
    let client = AuthServiceClient::new("internal-key".to_owned(), server.uri());
    assert_eq!(
        client
            .amalgament_settle_ai_message(
                organization_id,
                message_id,
                &reservation_ids,
                SettleAiMessageLine {
                    tier: SettleAiMessageTier::Standard,
                    input_tokens: 10,
                    cached_input_tokens: 2,
                    output_tokens: 5,
                    provider_cost_micros: 1300,
                },
                &[
                    SettleAiAttemptModel {
                        model: "claude-haiku-4-5".to_owned(),
                        chat: true,
                    },
                    SettleAiAttemptModel {
                        model: "openrouter/anthropic/claude-haiku-4.5".to_owned(),
                        chat: true,
                    },
                ],
            )
            .await
            .unwrap(),
        SettledAiMessage {
            charged_minor: 1,
            replayed: false,
        }
    );
    server.verify().await;
}

#[tokio::test]
async fn settlement_conflicts_are_distinct_from_bridge_outages() {
    for status in [400, 409, 422, 503] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/internal/amalgament/credits/settle"))
            .respond_with(ResponseTemplate::new(status))
            .expect(1)
            .mount(&server)
            .await;
        let client = AuthServiceClient::new("internal-key".to_owned(), server.uri());
        let result = client
            .amalgament_settle_ai_message(
                uuid::Uuid::now_v7(),
                uuid::Uuid::now_v7(),
                &[uuid::Uuid::now_v7()],
                SettleAiMessageLine {
                    tier: SettleAiMessageTier::Premium,
                    input_tokens: 1,
                    cached_input_tokens: 0,
                    output_tokens: 0,
                    provider_cost_micros: 1,
                },
                &[],
            )
            .await;
        assert_eq!(
            matches!(result, Err(AuthServiceClientError::Conflict)),
            status != 503
        );
        server.verify().await;
    }
}

#[tokio::test]
async fn releases_only_the_original_attempt_hold() {
    let server = MockServer::start().await;
    let organization_id = uuid::Uuid::now_v7();
    let message_id = uuid::Uuid::now_v7();
    let attempt_id = uuid::Uuid::now_v7();
    let reservation_id = uuid::Uuid::now_v7();
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/release"))
        .and(header(INTERNAL_AUTH_HEADER_KEY, "internal-key"))
        .and(body_json(serde_json::json!({
            "organizationId": organization_id,
            "messageId": message_id,
            "attemptId": attempt_id,
            "reservationId": reservation_id,
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"released": true})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let client = AuthServiceClient::new("internal-key".to_owned(), server.uri());
    assert!(
        client
            .amalgament_release_ai_attempt(organization_id, message_id, attempt_id, reservation_id)
            .await
            .unwrap()
            .released
    );
    server.verify().await;
}

#[test]
fn serializes_to_the_route_shape() {
    assert_eq!(
        serde_json::to_value(PlatformCreditCheck::NotLinked).unwrap(),
        serde_json::json!({ "linked": false })
    );
    assert_eq!(
        serde_json::to_value(PlatformCreditCheck::Denied(PlatformCreditDenial::NotMember)).unwrap(),
        serde_json::json!({ "linked": true, "allowed": false, "reason": "not_member" })
    );
}

async fn import_answer(
    status: u16,
    body: serde_json::Value,
) -> Result<PlatformImportCheck, AuthServiceClientError> {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/imports/check"))
        .and(header(INTERNAL_AUTH_HEADER_KEY, "internal-key"))
        .and(body_json(
            serde_json::json!({ "userId": "macro|imports@example.invalid" }),
        ))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .expect(1)
        .mount(&server)
        .await;
    let client = AuthServiceClient::new("internal-key".to_string(), server.uri());
    client
        .amalgament_import_check("macro|imports@example.invalid")
        .await
}

#[tokio::test]
async fn reads_each_answer_of_the_import_check_route() {
    assert_eq!(
        import_answer(200, serde_json::json!({ "linked": false }))
            .await
            .unwrap(),
        PlatformImportCheck::NotLinked
    );
    assert_eq!(
        import_answer(
            200,
            serde_json::json!({ "linked": true, "purchased": true })
        )
        .await
        .unwrap(),
        PlatformImportCheck::Purchased
    );
    assert_eq!(
        import_answer(
            200,
            serde_json::json!({ "linked": true, "purchased": false })
        )
        .await
        .unwrap(),
        PlatformImportCheck::NotPurchased
    );
    // An outage or a linked answer without a verdict is an error, never a purchase.
    assert!(import_answer(503, serde_json::json!({})).await.is_err());
    assert!(
        import_answer(200, serde_json::json!({ "linked": true }))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn sends_a_tripped_import_limit_and_reads_whether_it_was_emailed() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/imports/limit-tripped"))
        .and(header(INTERNAL_AUTH_HEADER_KEY, "internal-key"))
        .and(body_json(serde_json::json!({
            "userId": "macro|imports@example.invalid",
            "limit": "run_ceiling",
            "app": "hubspot",
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "alerted": true })),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/imports/limit-tripped"))
        .and(body_json(
            serde_json::json!({ "limit": "all_orgs_day", "calls": 1_000_001 }),
        ))
        .respond_with(ResponseTemplate::new(503))
        .expect(1)
        .mount(&server)
        .await;
    let client = AuthServiceClient::new("internal-key".to_string(), server.uri());
    assert_eq!(
        client
            .amalgament_import_limit_tripped(
                Some("macro|imports@example.invalid"),
                "run_ceiling",
                Some("hubspot"),
                None,
            )
            .await
            .unwrap(),
        ImportLimitAlertOutcome::Emailed
    );
    // An outage is an error, so the workspace sends it again.
    assert!(
        client
            .amalgament_import_limit_tripped(None, "all_orgs_day", None, Some(1_000_001))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_refused_import_limit_alert_is_rejected_not_retried() {
    for status in [400, 404, 422] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/internal/amalgament/imports/limit-tripped"))
            .respond_with(ResponseTemplate::new(status))
            .mount(&server)
            .await;
        let client = AuthServiceClient::new("internal-key".to_string(), server.uri());
        assert_eq!(
            client
                .amalgament_import_limit_tripped(None, "starts", Some("asana"), None)
                .await
                .unwrap(),
            ImportLimitAlertOutcome::Rejected
        );
    }
}

#[tokio::test]
async fn reads_the_staff_check_route() {
    for (status, body, expected) in [
        (200, serde_json::json!({ "staff": true }), Some(true)),
        (200, serde_json::json!({ "staff": false }), Some(false)),
        (503, serde_json::json!({}), None),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/internal/amalgament/staff/check"))
            .and(header(INTERNAL_AUTH_HEADER_KEY, "internal-key"))
            .and(body_json(
                serde_json::json!({ "userId": "macro|staff@example.invalid" }),
            ))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .expect(1)
            .mount(&server)
            .await;
        let client = AuthServiceClient::new("internal-key".to_string(), server.uri());
        let answer = client
            .amalgament_staff_check("macro|staff@example.invalid")
            .await;
        assert_eq!(answer.ok(), expected);
    }
}

#[tokio::test]
async fn reads_the_staff_budget_and_refuses_a_staff_answer_without_one() {
    let platform_user_id = uuid::Uuid::now_v7();
    for (status, body, expected) in [
        (
            200,
            serde_json::json!({
                "staff": true,
                "platformUserId": platform_user_id,
                "dailyCapMicros": "100000000",
            }),
            Some(Some(StaffBudget {
                platform_user_id,
                daily_cap_micros: 100_000_000,
            })),
        ),
        (200, serde_json::json!({ "staff": false }), Some(None)),
        // An older authentication service answers staff without a budget.
        (200, serde_json::json!({ "staff": true }), None),
        (
            200,
            serde_json::json!({ "staff": true, "platformUserId": platform_user_id }),
            None,
        ),
        (
            200,
            serde_json::json!({
                "staff": true,
                "platformUserId": uuid::Uuid::nil(),
                "dailyCapMicros": "1",
            }),
            None,
        ),
        (503, serde_json::json!({}), None),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/internal/amalgament/staff/check"))
            .and(header(INTERNAL_AUTH_HEADER_KEY, "internal-key"))
            .and(body_json(
                serde_json::json!({ "userId": "macro|staff@example.invalid" }),
            ))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .expect(1)
            .mount(&server)
            .await;
        let client = AuthServiceClient::new("internal-key".to_string(), server.uri());
        let answer = client
            .amalgament_staff_budget("macro|staff@example.invalid")
            .await;
        assert_eq!(answer.ok(), expected);
    }
}

#[tokio::test]
async fn trims_one_attempt_hold_with_its_usage_and_model() {
    let server = MockServer::start().await;
    let organization_id = uuid::Uuid::now_v7();
    let message_id = uuid::Uuid::now_v7();
    let attempt_id = uuid::Uuid::now_v7();
    let reservation_id = uuid::Uuid::now_v7();
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/trim"))
        .and(header(INTERNAL_AUTH_HEADER_KEY, "internal-key"))
        .and(body_json(serde_json::json!({
            "organizationId": organization_id,
            "messageId": message_id,
            "attemptId": attempt_id,
            "reservationId": reservation_id,
            "attempt": {
                "inputTokens": "40000",
                "cachedInputTokens": "1000",
                "outputTokens": "2000",
                "providerCostMicros": "12000",
                "model": {"model": "claude-opus-5-5", "chat": false},
            },
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "amountMinor": "3", "trimmed": true,
        })))
        .expect(1)
        .mount(&server)
        .await;
    let client = AuthServiceClient::new("internal-key".to_owned(), server.uri());
    assert_eq!(
        client
            .amalgament_trim_ai_attempt(
                organization_id,
                message_id,
                attempt_id,
                reservation_id,
                TrimAiAttemptUsage {
                    input_tokens: 40_000,
                    cached_input_tokens: 1_000,
                    output_tokens: 2_000,
                    provider_cost_micros: 12_000,
                },
                &SettleAiAttemptModel {
                    model: "claude-opus-5-5".to_owned(),
                    chat: false,
                },
            )
            .await
            .unwrap(),
        TrimmedAiAttempt {
            amount_minor: 3,
            trimmed: true,
            raised: false,
        }
    );
    server.verify().await;
}

#[tokio::test]
async fn trim_conflicts_are_distinct_from_bridge_outages() {
    for status in [400, 409, 422, 503] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/internal/amalgament/credits/trim"))
            .respond_with(ResponseTemplate::new(status))
            .expect(1)
            .mount(&server)
            .await;
        let client = AuthServiceClient::new("internal-key".to_owned(), server.uri());
        let result = client
            .amalgament_trim_ai_attempt(
                uuid::Uuid::now_v7(),
                uuid::Uuid::now_v7(),
                uuid::Uuid::now_v7(),
                uuid::Uuid::now_v7(),
                TrimAiAttemptUsage {
                    input_tokens: 1,
                    cached_input_tokens: 0,
                    output_tokens: 0,
                    provider_cost_micros: 1,
                },
                &SettleAiAttemptModel {
                    model: "claude-opus-5-5".to_owned(),
                    chat: true,
                },
            )
            .await;
        assert_eq!(
            matches!(result, Err(AuthServiceClientError::Conflict)),
            status != 503
        );
        server.verify().await;
    }
}

#[tokio::test]
async fn a_research_reserve_names_its_model_and_an_ai_reserve_names_none() {
    for model in [Some("research/treg"), None] {
        let server = MockServer::start().await;
        let message_id = uuid::Uuid::now_v7();
        let attempt_id = uuid::Uuid::now_v7();
        let mut expected = serde_json::json!({
            "userId": "macro|credits@example.invalid",
            "messageId": message_id,
            "attemptId": attempt_id,
            "maxProviderCostMicros": "50000",
            "maxTokens": "1",
        });
        if let Some(model) = model {
            expected["model"] = serde_json::json!(model);
        }
        Mock::given(method("POST"))
            .and(path("/internal/amalgament/credits/reserve"))
            .and(body_json(expected))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "organizationId": uuid::Uuid::now_v7(),
                "reservationId": uuid::Uuid::now_v7(),
                "amountMinor": 5,
                "replayed": false,
            })))
            .expect(1)
            .mount(&server)
            .await;
        let client = AuthServiceClient::new("internal-key".to_owned(), server.uri());
        assert!(
            client
                .amalgament_reserve_ai_attempt(
                    "macro|credits@example.invalid",
                    message_id,
                    attempt_id,
                    50_000,
                    1,
                    model,
                    false,
                )
                .await
                .is_ok()
        );
        server.verify().await;
    }
}
