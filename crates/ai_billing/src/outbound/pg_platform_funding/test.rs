use ai_usage::AiFeature;
use ai_usage::domain::financial::{
    AuthorizedInvocation, FinalizeInvocation, InvocationState, ProviderModel, ProviderOutcome,
    RateVersion, RunId, TokenRates, TrustedTokenUsage, UnresolvedReason, UsageEvidence,
};
use ai_usage::domain::financial_service::{
    CacheWritePolicy, CounterSemantics, FinancialRateCatalog, FinancialUsageRepo, RatePublication,
};
use ai_usage::outbound::PgFinancialUsageRepo;
use chrono::DateTime;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::user_id::MacroUserIdStr;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header, method, path},
};

use super::*;

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn one_platform_hold_survives_authorization_replay(pool: PgPool) {
    let platform = MockServer::start().await;
    let organization_id = Uuid::now_v7();
    let reservation_id = Uuid::now_v7();
    let request = BeginInvocation {
        run_id: RunId::new(),
        invocation_id: InvocationId::new(),
        user: MacroUserIdStr::try_from("macro|funding@example.invalid".to_owned()).unwrap(),
        feature: AiFeature::Chat,
        entity: None,
        model: ProviderModel::new("anthropic", "claude-test").unwrap(),
        occurred_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
        token_budget: TrustedTokenUsage::from_disjoint(10, 1, 0, 0, 0),
        worst_case: TrustedTokenUsage::from_disjoint(10, 1, 0, 0, 0),
    };
    let rate = RateSnapshot {
        version: RateVersion::new(),
        model: request.model.clone(),
        effective_at: request.occurred_at,
        tokens: TokenRates {
            input: 1_000_000,
            output: 1_000_000,
            cache_read: 0,
            cache_write: 0,
            reasoning: 0,
        },
    };
    let journal = PgFinancialUsageRepo::new(pool.clone());
    journal
        .publish(RatePublication {
            snapshot: rate.clone(),
            provider_tokens: rate.tokens,
            supplier_fee_bps: 0,
            valid_until: rate.effective_at + chrono::Duration::days(1),
            source: "test-only-rate".to_owned(),
            verified_at: rate.effective_at,
            cache_write_policy: CacheWritePolicy::NotApplicable,
            counter_semantics: CounterSemantics::Disjoint,
        })
        .await
        .unwrap();
    journal
        .prepare(request.clone(), rate.clone())
        .await
        .unwrap();
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/reserve"))
        .and(header("x-internal-auth-key", "test-key"))
        .and(body_json(serde_json::json!({
            "userId": request.user.as_ref(),
            "messageId": request.run_id.as_uuid(),
            "attemptId": request.invocation_id.as_uuid(),
            "maxProviderCostMicros": "11",
            "maxTokens": "11",
            "allowShortfall": true,
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "organizationId": organization_id,
            "reservationId": reservation_id,
            "amountMinor": 1,
            "replayed": false,
        })))
        .expect(1)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/arm"))
        .and(header("x-internal-auth-key", "test-key"))
        .and(body_json(serde_json::json!({
            "userId": request.user.as_ref(),
            "organizationId": organization_id,
            "messageId": request.run_id.as_uuid(),
            "attemptId": request.invocation_id.as_uuid(),
            "reservationId": reservation_id,
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"armed": true})))
        .expect(2)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/release"))
        .and(body_json(serde_json::json!({
            "organizationId": organization_id,
            "messageId": request.run_id.as_uuid(),
            "attemptId": request.invocation_id.as_uuid(),
            "reservationId": reservation_id,
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"released": true})),
        )
        .expect(1)
        .mount(&platform)
        .await;
    let funding = PgPlatformFunding::new(
        pool.clone(),
        Arc::new(AuthServiceClient::new(
            "test-key".to_owned(),
            platform.uri(),
        )),
    );
    let (first, replay) = tokio::join!(
        funding.authorize(request.clone(), rate.clone()),
        funding.authorize(request.clone(), rate.clone()),
    );
    let first = first.unwrap();
    let replay = replay.unwrap();
    assert_eq!(first, replay);
    assert_eq!(first.id.as_uuid(), reservation_id);
    let orphan = BeginInvocation {
        run_id: RunId::new(),
        invocation_id: InvocationId::new(),
        ..request.clone()
    };
    journal.prepare(orphan.clone(), rate.clone()).await.unwrap();
    sqlx::query!(
        r#"INSERT INTO ai_platform_attempt_funding
           (invocation_id, run_id, organization_id, reservation_id, amount_minor,
            maximum_public_usage, max_provider_cost_micros, max_tokens, created_at)
           VALUES ($1, $2, $3, $4, 1, 11000000, 11, 11, now() - interval '2 hours')"#,
        orphan.invocation_id.as_uuid(),
        orphan.run_id.as_uuid(),
        organization_id,
        Uuid::now_v7(),
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        funding.pending_orphaned_runs(10).await.unwrap(),
        vec![orphan.run_id]
    );
    assert!(funding.close_run(request.run_id).await.unwrap());
    assert!(!funding.close_run(request.run_id).await.unwrap());
    assert_eq!(
        funding.pending_closed_runs(None, 10).await.unwrap(),
        vec![request.run_id]
    );
    assert!(
        funding
            .pending_closed_runs(Some(request.run_id), 10)
            .await
            .unwrap()
            .is_empty()
    );
    let later_attempt = BeginInvocation {
        invocation_id: InvocationId::new(),
        ..request.clone()
    };
    journal
        .prepare(later_attempt.clone(), rate.clone())
        .await
        .unwrap();
    assert!(matches!(
        funding.authorize(later_attempt, rate.clone()).await,
        Err(FinancialError::FundingDenied)
    ));
    let record = InvocationRecord {
        admission: AuthorizedInvocation {
            request: request.clone(),
            rate: rate.clone(),
            funding: first,
        },
        state: InvocationState::Unresolved {
            evidence: FinalizeInvocation {
                invocation_id: request.invocation_id,
                occurred_at: request.occurred_at,
                provider_request_id: None,
                outcome: ProviderOutcome::Unknown,
                usage: UsageEvidence::Missing(UnresolvedReason::Interrupted),
            },
        },
    };
    assert!(matches!(
        funding.finalize(record).await,
        Ok(FundingHandoff::Deferred)
    ));
    let changed = BeginInvocation {
        token_budget: TrustedTokenUsage::from_disjoint(11, 1, 0, 0, 0),
        worst_case: TrustedTokenUsage::from_disjoint(11, 1, 0, 0, 0),
        ..request.clone()
    };
    assert!(funding.authorize(changed, rate).await.is_err());
    assert_eq!(
        funding.settle_closed_run(request.run_id).await.unwrap(),
        Some(0)
    );
    assert_eq!(
        funding.settle_closed_run(request.run_id).await.unwrap(),
        Some(0)
    );
    let releases: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM ai_platform_attempt_release WHERE invocation_id = $1",
    )
    .bind(request.invocation_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(releases, 1);
    funding.close_run(orphan.run_id).await.unwrap();
    assert!(funding.pending_orphaned_runs(10).await.unwrap().is_empty());
    platform.verify().await;
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn closed_run_settles_original_hold_once_from_journal_evidence(pool: PgPool) {
    let platform = MockServer::start().await;
    let organization_id = Uuid::now_v7();
    let reservation_id = Uuid::now_v7();
    let request = BeginInvocation {
        run_id: RunId::new(),
        invocation_id: InvocationId::new(),
        user: MacroUserIdStr::try_from("macro|settlement@example.invalid".to_owned()).unwrap(),
        feature: AiFeature::Chat,
        entity: None,
        model: ProviderModel::new("anthropic", "claude-test").unwrap(),
        occurred_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
        token_budget: TrustedTokenUsage::from_disjoint(10, 1, 0, 0, 0),
        worst_case: TrustedTokenUsage::from_disjoint(10, 1, 0, 0, 0),
    };
    let rate = RateSnapshot {
        version: RateVersion::new(),
        model: request.model.clone(),
        effective_at: request.occurred_at,
        tokens: TokenRates {
            input: 1_000_000,
            output: 1_000_000,
            cache_read: 0,
            cache_write: 0,
            reasoning: 0,
        },
    };
    let journal = PgFinancialUsageRepo::new(pool.clone());
    journal
        .publish(RatePublication {
            snapshot: rate.clone(),
            provider_tokens: rate.tokens,
            supplier_fee_bps: 0,
            valid_until: rate.effective_at + chrono::Duration::days(1),
            source: "test-only-rate".to_owned(),
            verified_at: rate.effective_at,
            cache_write_policy: CacheWritePolicy::NotApplicable,
            counter_semantics: CounterSemantics::Disjoint,
        })
        .await
        .unwrap();
    journal
        .prepare(request.clone(), rate.clone())
        .await
        .unwrap();
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/reserve"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "organizationId": organization_id,
            "reservationId": reservation_id,
            "amountMinor": 1,
            "replayed": false,
        })))
        .expect(1)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/arm"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"armed": true})))
        .expect(1)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/settle"))
        .and(body_json(serde_json::json!({
            "organizationId": organization_id,
            "messageId": request.run_id.as_uuid(),
            "reservationIds": [reservation_id],
            "message": {
                "tier": "premium",
                "inputTokens": "7",
                "cachedInputTokens": "0",
                "outputTokens": "1",
                "providerCostMicros": "8",
                "attempts": [{"model": "claude-test", "chat": true}],
            },
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "chargedMinor": "1", "replayed": false,
        })))
        .expect(1)
        .mount(&platform)
        .await;
    let funding = PgPlatformFunding::new(
        pool.clone(),
        Arc::new(AuthServiceClient::new(
            "test-key".to_owned(),
            platform.uri(),
        )),
    );
    let authorization = funding
        .authorize(request.clone(), rate.clone())
        .await
        .unwrap();
    let admission = AuthorizedInvocation {
        request: request.clone(),
        rate: rate.clone(),
        funding: authorization,
    };
    journal.admit(admission.clone()).await.unwrap();
    assert!(funding.close_run(request.run_id).await.unwrap());
    assert_eq!(
        funding.pending_closed_runs(None, 10).await.unwrap(),
        vec![request.run_id]
    );
    assert_eq!(
        funding.settle_closed_run(request.run_id).await.unwrap(),
        None
    );
    let usage = TrustedTokenUsage::from_disjoint(7, 1, 0, 0, 0);
    let final_record = InvocationRecord {
        admission,
        state: InvocationState::Priced {
            evidence: FinalizeInvocation {
                invocation_id: request.invocation_id,
                occurred_at: request.occurred_at,
                provider_request_id: None,
                outcome: ProviderOutcome::Succeeded,
                usage: UsageEvidence::Reported(usage),
            },
            public_usage: rate.tokens.price(usage).unwrap(),
        },
    };
    journal.finish(final_record.clone()).await.unwrap();
    assert_eq!(
        funding.finalize(final_record.clone()).await.unwrap(),
        FundingHandoff::Deferred
    );
    assert_eq!(
        funding.settle_closed_run(request.run_id).await.unwrap(),
        Some(1)
    );
    assert_eq!(
        funding.settle_closed_run(request.run_id).await.unwrap(),
        Some(1)
    );
    assert!(
        funding
            .pending_closed_runs(None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        funding.finalize(final_record).await.unwrap(),
        FundingHandoff::Acknowledged
    );
    let acknowledged: bool = sqlx::query_scalar(
        "SELECT funding_acknowledged FROM ai_financial_invocation WHERE invocation_id = $1",
    )
    .bind(request.invocation_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(acknowledged);
    // A customer's hold is the platform's: no staff cost is held or recorded.
    let staff_days: i64 = sqlx::query_scalar("SELECT count(*) FROM amalgament_staff_cost_day")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(staff_days, 0);
    platform.verify().await;
}

/// One admitted attempt of a closed run, finished as `state`, settled against
/// a platform that expects `line` and answers `charged`. Returns what
/// settlement reported and what the hold recorded.
async fn settle_one(
    pool: PgPool,
    finish: impl FnOnce(&BeginInvocation) -> Option<(ProviderOutcome, UsageEvidence)>,
    line: serde_json::Value,
    charged: &str,
) -> (Option<u64>, Option<i64>, Option<i64>) {
    let platform = MockServer::start().await;
    let organization_id = Uuid::now_v7();
    let reservation_id = Uuid::now_v7();
    let request = BeginInvocation {
        run_id: RunId::new(),
        invocation_id: InvocationId::new(),
        user: MacroUserIdStr::try_from("macro|terminal@example.invalid".to_owned()).unwrap(),
        feature: AiFeature::CallSummary,
        entity: None,
        model: ProviderModel::new("anthropic", "claude-test").unwrap(),
        occurred_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
        token_budget: TrustedTokenUsage::from_disjoint(10, 1, 0, 0, 0),
        worst_case: TrustedTokenUsage::from_disjoint(10, 1, 0, 0, 0),
    };
    let rate = RateSnapshot {
        version: RateVersion::new(),
        model: request.model.clone(),
        effective_at: request.occurred_at,
        tokens: TokenRates {
            input: 1_000_000,
            output: 1_000_000,
            cache_read: 0,
            cache_write: 0,
            reasoning: 0,
        },
    };
    let journal = PgFinancialUsageRepo::new(pool.clone());
    journal
        .publish(RatePublication {
            snapshot: rate.clone(),
            provider_tokens: rate.tokens,
            supplier_fee_bps: 0,
            valid_until: rate.effective_at + chrono::Duration::days(1),
            source: "test-only-rate".to_owned(),
            verified_at: rate.effective_at,
            cache_write_policy: CacheWritePolicy::NotApplicable,
            counter_semantics: CounterSemantics::Disjoint,
        })
        .await
        .unwrap();
    journal
        .prepare(request.clone(), rate.clone())
        .await
        .unwrap();
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/reserve"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "organizationId": organization_id,
            "reservationId": reservation_id,
            "amountMinor": 1,
            "replayed": false,
        })))
        .expect(1)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/arm"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"armed": true})))
        .expect(1)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/settle"))
        .and(body_json(serde_json::json!({
            "organizationId": organization_id,
            "messageId": request.run_id.as_uuid(),
            "reservationIds": [reservation_id],
            "message": line,
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "chargedMinor": charged, "replayed": false,
        })))
        .expect(1)
        .mount(&platform)
        .await;
    let funding = PgPlatformFunding::new(
        pool.clone(),
        Arc::new(AuthServiceClient::new(
            "test-key".to_owned(),
            platform.uri(),
        )),
    );
    let authorization = funding
        .authorize(request.clone(), rate.clone())
        .await
        .unwrap();
    let admission = AuthorizedInvocation {
        request: request.clone(),
        rate,
        funding: authorization,
    };
    journal.admit(admission.clone()).await.unwrap();
    if let Some((outcome, usage)) = finish(&request) {
        journal
            .finish(InvocationRecord {
                admission,
                state: InvocationState::Unresolved {
                    evidence: FinalizeInvocation {
                        invocation_id: request.invocation_id,
                        occurred_at: request.occurred_at,
                        provider_request_id: None,
                        outcome,
                        usage,
                    },
                },
            })
            .await
            .unwrap();
    } else {
        // The process died after admission: the journal stays pending. Age
        // the hold past the deadline (its facts are otherwise immutable).
        let mut conn = pool.acquire().await.unwrap();
        for statement in [
            "ALTER TABLE ai_platform_attempt_funding DISABLE TRIGGER ai_platform_attempt_funding_immutable",
            "UPDATE ai_platform_attempt_funding SET created_at = now() - interval '2 hours'",
            "ALTER TABLE ai_platform_attempt_funding ENABLE TRIGGER ai_platform_attempt_funding_immutable",
        ] {
            sqlx::query(statement).execute(&mut *conn).await.unwrap();
        }
    }
    assert!(funding.close_run(request.run_id).await.unwrap());
    let settled = funding.settle_closed_run(request.run_id).await.unwrap();
    // A replay changes nothing and charges nothing more.
    assert_eq!(
        funding.settle_closed_run(request.run_id).await.unwrap(),
        settled
    );
    let hold: Option<i64> = sqlx::query_scalar(
        "SELECT charged_minor FROM ai_platform_attempt_funding WHERE invocation_id = $1 AND settled_at IS NOT NULL",
    )
    .bind(request.invocation_id.as_uuid())
    .fetch_optional(&pool)
    .await
    .unwrap();
    assert!(funding.pending_orphaned_runs(10).await.unwrap().is_empty());
    platform.verify().await;
    let forgone: Option<i64> = sqlx::query_scalar(
        "SELECT forgone_provider_cost_micros FROM ai_platform_attempt_write_off WHERE invocation_id = $1",
    )
    .bind(request.invocation_id.as_uuid())
    .fetch_optional(&pool)
    .await
    .unwrap();
    (settled, hold, forgone)
}

/// A provider error with no usage (which the provider does not bill) settles
/// at zero, frees its hold, and no longer leaves the message uncharged.
///
/// The pool has one connection: authorization and settlement read their own
/// state on the connection they lock, never waiting on the pool for another.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_failed_attempt_without_usage_settles_at_zero(pool: PgPool) {
    let single = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(5))
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let (settled, hold, forgone) = settle_one(
        single,
        |_| {
            Some((
                ProviderOutcome::Failed,
                UsageEvidence::Missing(UnresolvedReason::UsageNotReported),
            ))
        },
        serde_json::json!({
            "tier": "premium",
            "inputTokens": "0",
            "cachedInputTokens": "0",
            "outputTokens": "0",
            "providerCostMicros": "0",
            "attempts": [{"model": "claude-test", "chat": false}],
        }),
        "0",
    )
    .await;
    assert_eq!(settled, Some(0));
    assert_eq!(hold, Some(0));
    assert_eq!(forgone, None, "a provider error is not our loss");
}

/// An attempt we lost (the process died after admission, before any provider
/// evidence) is charged nothing once its deadline passes, and its reserved
/// maximum is recorded as our write-off.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_attempt_lost_by_us_is_written_off_not_charged(pool: PgPool) {
    let (settled, hold, forgone) = settle_one(
        pool.clone(),
        |_| None,
        serde_json::json!({
            "tier": "premium",
            "inputTokens": "0",
            "cachedInputTokens": "0",
            "outputTokens": "0",
            "providerCostMicros": "0",
            "attempts": [{"model": "claude-test", "chat": false}],
        }),
        "0",
    )
    .await;
    assert_eq!(settled, Some(0));
    assert_eq!(hold, Some(0));
    assert_eq!(
        forgone,
        Some(11),
        "the reserved maximum is the recorded loss"
    );
    let (rows, forgone_minor): (i64, Option<i64>) =
        sqlx::query_as("SELECT count(*), max(forgone_minor) FROM ai_platform_attempt_write_off")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        (rows, forgone_minor),
        (1, Some(1)),
        "written off once, replay included"
    );
}

/// An interrupted attempt of unknown outcome may have been billed up to its
/// hold, so it is charged the hold's reserved maximum rather than nothing.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_interrupted_attempt_is_charged_its_reserved_maximum(pool: PgPool) {
    let (settled, hold, forgone) = settle_one(
        pool,
        |_| {
            Some((
                ProviderOutcome::Unknown,
                UsageEvidence::Missing(UnresolvedReason::Interrupted),
            ))
        },
        serde_json::json!({
            "tier": "premium",
            "inputTokens": "11",
            "cachedInputTokens": "0",
            "outputTokens": "0",
            "providerCostMicros": "11",
            "attempts": [{"model": "claude-test", "chat": false}],
        }),
        "3",
    )
    .await;
    assert_eq!(settled, Some(3));
    assert_eq!(hold, Some(3));
    assert_eq!(
        forgone, None,
        "a call the provider reported is not our loss"
    );
}

fn unresolved(outcome: ProviderOutcome, reason: UnresolvedReason) -> InvocationState {
    InvocationState::Unresolved {
        evidence: FinalizeInvocation {
            invocation_id: InvocationId::new(),
            occurred_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
            provider_request_id: None,
            outcome,
            usage: UsageEvidence::Missing(reason),
        },
    }
}

/// Every journal state has a terminal charge; only a pending attempt inside
/// its deadline waits.
#[test]
fn every_attempt_state_has_a_terminal_charge() {
    let failed = unresolved(ProviderOutcome::Failed, UnresolvedReason::UsageNotReported);
    assert!(matches!(
        AttemptCharge::of(&failed, false),
        Ok(Some(AttemptCharge::Zero))
    ));
    for outcome in [
        ProviderOutcome::Unknown,
        ProviderOutcome::Cancelled,
        ProviderOutcome::Succeeded,
    ] {
        let state = unresolved(outcome, UnresolvedReason::Interrupted);
        assert!(matches!(
            AttemptCharge::of(&state, false),
            Ok(Some(AttemptCharge::Maximum))
        ));
    }
    assert!(matches!(
        AttemptCharge::of(&InvocationState::Pending, false),
        Ok(None)
    ));
    assert!(matches!(
        AttemptCharge::of(&InvocationState::Pending, true),
        Ok(Some(AttemptCharge::WrittenOff))
    ));
}

/// Shares follow provider cost and add up to the platform's charge exactly.
#[test]
fn charges_are_apportioned_exactly() {
    let (a, b, c) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    let shares = apportion(10, &[(a, 1), (b, 2), (c, 0)]).unwrap();
    assert_eq!(shares.iter().map(|(_, share)| share).sum::<u64>(), 10);
    assert_eq!(shares, vec![(a, 3), (b, 7), (c, 0)]);
    let zero_cost = apportion(4, &[(a, 0), (b, 0)]).unwrap();
    assert_eq!(zero_cost, vec![(a, 4), (b, 0)]);
}

/// A platform refusal for money (402) is insufficient credit, or the spending
/// limit when its code says so; each is told in plain words. For
/// membership (403) or past the message's attempt limit (422) it is a
/// funding denial. Each ends the turn, not an outage, and stores no hold.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn platform_refusals_are_funding_denials(pool: PgPool) {
    let rate = RateSnapshot {
        version: RateVersion::new(),
        model: ProviderModel::new("anthropic", "claude-test").unwrap(),
        effective_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
        tokens: TokenRates {
            input: 1_000_000,
            output: 1_000_000,
            cache_read: 0,
            cache_write: 0,
            reasoning: 0,
        },
    };
    let journal = PgFinancialUsageRepo::new(pool.clone());
    journal
        .publish(RatePublication {
            snapshot: rate.clone(),
            provider_tokens: rate.tokens,
            supplier_fee_bps: 0,
            valid_until: rate.effective_at + chrono::Duration::days(1),
            source: "test-only-rate".to_owned(),
            verified_at: rate.effective_at,
            cache_write_policy: CacheWritePolicy::NotApplicable,
            counter_semantics: CounterSemantics::Disjoint,
        })
        .await
        .unwrap();
    // A 402 with the spending-limit code is its own refusal: an owner can
    // raise the limit. Any other 402 is no credit.
    for (status, body) in [
        (402, serde_json::json!({"error": "ai_limit_reached"})),
        (402, serde_json::json!({"code": "ai_limit_reached"})),
        (403, serde_json::json!({"error": "ai_limit_reached"})),
        (422, serde_json::json!({"error": "ai_limit_reached"})),
    ] {
        let limit = body.get("code").is_some();
        let platform = MockServer::start().await;
        let request = BeginInvocation {
            run_id: RunId::new(),
            invocation_id: InvocationId::new(),
            user: MacroUserIdStr::try_from("macro|refused@example.invalid".to_owned()).unwrap(),
            feature: AiFeature::Chat,
            entity: None,
            model: ProviderModel::new("anthropic", "claude-test").unwrap(),
            occurred_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
            token_budget: TrustedTokenUsage::from_disjoint(10, 1, 0, 0, 0),
            worst_case: TrustedTokenUsage::from_disjoint(10, 1, 0, 0, 0),
        };
        journal
            .prepare(request.clone(), rate.clone())
            .await
            .unwrap();
        Mock::given(method("POST"))
            .and(path("/internal/amalgament/credits/reserve"))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .expect(1)
            .mount(&platform)
            .await;
        let funding = PgPlatformFunding::new(
            pool.clone(),
            Arc::new(AuthServiceClient::new(
                "test-key".to_owned(),
                platform.uri(),
            )),
        );
        let refused = funding.authorize(request.clone(), rate.clone()).await;
        assert!(
            if limit {
                matches!(refused, Err(FinancialError::SpendLimitReached))
            } else if status == 402 {
                matches!(refused, Err(FinancialError::InsufficientCredit))
            } else {
                matches!(refused, Err(FinancialError::FundingDenied))
            },
            "{status}: {refused:?}"
        );
        assert!(
            funding
                .stored(request.invocation_id)
                .await
                .unwrap()
                .is_none()
        );
        platform.verify().await;
    }
}

/// Attempts of one run fund in parallel on a small pool: none waits on the
/// run lock while another attempt's platform call is in flight, and none asks
/// the pool for a second connection.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn concurrent_first_attempts_of_one_run_fund_on_a_small_pool(pool: PgPool) {
    let small = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .acquire_timeout(std::time::Duration::from_secs(5))
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let platform = MockServer::start().await;
    let organization_id = Uuid::now_v7();
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/reserve"))
        .respond_with(move |_: &wiremock::Request| {
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({
                    "organizationId": organization_id,
                    "reservationId": Uuid::now_v7(),
                    "amountMinor": 1,
                    "replayed": false,
                }))
                .set_delay(std::time::Duration::from_secs(1))
        })
        .expect(8)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/arm"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"armed": true})))
        .expect(8)
        .mount(&platform)
        .await;
    let run_id = RunId::new();
    let rate = RateSnapshot {
        version: RateVersion::new(),
        model: ProviderModel::new("anthropic", "claude-test").unwrap(),
        effective_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
        tokens: TokenRates {
            input: 1_000_000,
            output: 1_000_000,
            cache_read: 0,
            cache_write: 0,
            reasoning: 0,
        },
    };
    let journal = PgFinancialUsageRepo::new(small.clone());
    journal
        .publish(RatePublication {
            snapshot: rate.clone(),
            provider_tokens: rate.tokens,
            supplier_fee_bps: 0,
            valid_until: rate.effective_at + chrono::Duration::days(1),
            source: "test-only-rate".to_owned(),
            verified_at: rate.effective_at,
            cache_write_policy: CacheWritePolicy::NotApplicable,
            counter_semantics: CounterSemantics::Disjoint,
        })
        .await
        .unwrap();
    let mut requests = Vec::new();
    for _ in 0..8 {
        let request = BeginInvocation {
            run_id,
            invocation_id: InvocationId::new(),
            user: MacroUserIdStr::try_from("macro|parallel@example.invalid".to_owned()).unwrap(),
            feature: AiFeature::Chat,
            entity: None,
            model: rate.model.clone(),
            occurred_at: rate.effective_at,
            token_budget: TrustedTokenUsage::from_disjoint(10, 1, 0, 0, 0),
            worst_case: TrustedTokenUsage::from_disjoint(10, 1, 0, 0, 0),
        };
        journal
            .prepare(request.clone(), rate.clone())
            .await
            .unwrap();
        requests.push(request);
    }
    let funding = Arc::new(PgPlatformFunding::new(
        small,
        Arc::new(AuthServiceClient::new(
            "test-key".to_owned(),
            platform.uri(),
        )),
    ));
    let started = std::time::Instant::now();
    let mut attempts = tokio::task::JoinSet::new();
    for request in requests {
        let funding = funding.clone();
        let rate = rate.clone();
        attempts.spawn(async move { funding.authorize(request, rate).await });
    }
    while let Some(result) = attempts.join_next().await {
        result.unwrap().unwrap();
    }
    // Four connections, one-second platform calls: in parallel the eight
    // finish in about two waves; serialized on the run lock, eight seconds.
    assert!(
        started.elapsed() < std::time::Duration::from_secs(6),
        "attempts of one run were serialized: {:?}",
        started.elapsed()
    );
    platform.verify().await;
}

/// A run whose newest hold is over an hour old is taken for abandoned, unless
/// it renewed its lease recently: a run waiting on a person keeps working.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_live_lease_keeps_a_long_run_out_of_the_orphan_scan(pool: PgPool) {
    let request = BeginInvocation {
        run_id: RunId::new(),
        invocation_id: InvocationId::new(),
        user: MacroUserIdStr::try_from("macro|lease@example.invalid".to_owned()).unwrap(),
        feature: AiFeature::AgentSession,
        entity: None,
        model: ProviderModel::new("anthropic", "claude-test").unwrap(),
        occurred_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
        token_budget: TrustedTokenUsage::from_disjoint(10, 1, 0, 0, 0),
        worst_case: TrustedTokenUsage::from_disjoint(10, 1, 0, 0, 0),
    };
    let rate = RateSnapshot {
        version: RateVersion::new(),
        model: request.model.clone(),
        effective_at: request.occurred_at,
        tokens: TokenRates {
            input: 1_000_000,
            output: 1_000_000,
            cache_read: 0,
            cache_write: 0,
            reasoning: 0,
        },
    };
    let journal = PgFinancialUsageRepo::new(pool.clone());
    journal
        .publish(RatePublication {
            snapshot: rate.clone(),
            provider_tokens: rate.tokens,
            supplier_fee_bps: 0,
            valid_until: rate.effective_at + chrono::Duration::days(1),
            source: "test-only-rate".to_owned(),
            verified_at: rate.effective_at,
            cache_write_policy: CacheWritePolicy::NotApplicable,
            counter_semantics: CounterSemantics::Disjoint,
        })
        .await
        .unwrap();
    journal.prepare(request.clone(), rate).await.unwrap();
    sqlx::query(
        r#"INSERT INTO ai_platform_attempt_funding
           (invocation_id, run_id, organization_id, reservation_id, amount_minor,
            maximum_public_usage, max_provider_cost_micros, max_tokens, created_at)
           VALUES ($1, $2, $3, $4, 1, 11000000, 11, 11, now() - interval '2 hours')"#,
    )
    .bind(request.invocation_id.as_uuid())
    .bind(request.run_id.as_uuid())
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .unwrap();
    let funding = PgPlatformFunding::new(
        pool.clone(),
        Arc::new(AuthServiceClient::new(
            "unused".to_owned(),
            "http://127.0.0.1:9".to_owned(),
        )),
    );
    assert_eq!(
        funding.pending_orphaned_runs(10).await.unwrap(),
        vec![request.run_id]
    );
    funding.renew_run(request.run_id).await.unwrap();
    assert!(funding.pending_orphaned_runs(10).await.unwrap().is_empty());
}

#[test]
fn attempts_name_the_model_usage_is_recorded_under() {
    let direct = attempt_model(
        &ProviderModel::new("anthropic", "claude-haiku-4-5").unwrap(),
        AiFeature::Chat,
    );
    assert_eq!(direct.model, "claude-haiku-4-5");
    assert!(direct.chat);
    let routed = attempt_model(
        &ProviderModel::new("openrouter", "anthropic/claude-haiku-4.5").unwrap(),
        AiFeature::CallSummary,
    );
    assert_eq!(routed.model, "openrouter/anthropic/claude-haiku-4.5");
    assert!(!routed.chat);
    let vercel = attempt_model(
        &ProviderModel::new("vercel", "openai/gpt-5.5").unwrap(),
        AiFeature::Chat,
    );
    assert_eq!(vercel.model, "vercel/openai/gpt-5.5");
    assert!(vercel.chat);
}

const STAFF_PLATFORM_USER: Uuid = Uuid::from_u128(0x5747_ff00_0000_7000_8000_0000_0000_0001);

/// A prepaid host where the platform answers every hold `{unbilled: true}`
/// and the staff check answers `staff`. Arm, release and settle on the
/// platform must never be called for an unbilled attempt.
struct StaffHost {
    platform: MockServer,
    funding: PgPlatformFunding,
    journal: PgFinancialUsageRepo,
    rate: RateSnapshot,
    template: BeginInvocation,
}

impl StaffHost {
    async fn new(pool: &PgPool, staff: ResponseTemplate) -> Self {
        // Each host publishes its own rate, so each names its own model.
        static HOSTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let host = HOSTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let platform = MockServer::start().await;
        let template = BeginInvocation {
            run_id: RunId::new(),
            invocation_id: InvocationId::new(),
            user: MacroUserIdStr::try_from("macro|staff@example.invalid".to_owned()).unwrap(),
            feature: AiFeature::Chat,
            entity: None,
            model: ProviderModel::new("anthropic", &format!("claude-test-{host}")).unwrap(),
            occurred_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
            token_budget: TrustedTokenUsage::from_disjoint(10, 1, 0, 0, 0),
            worst_case: TrustedTokenUsage::from_disjoint(10, 1, 0, 0, 0),
        };
        let rate = RateSnapshot {
            version: RateVersion::new(),
            model: template.model.clone(),
            effective_at: template.occurred_at,
            tokens: TokenRates {
                input: 1_000_000,
                output: 1_000_000,
                cache_read: 0,
                cache_write: 0,
                reasoning: 0,
            },
        };
        let journal = PgFinancialUsageRepo::new(pool.clone());
        journal
            .publish(RatePublication {
                snapshot: rate.clone(),
                provider_tokens: rate.tokens,
                supplier_fee_bps: 0,
                valid_until: rate.effective_at + chrono::Duration::days(1),
                source: "test-only-rate".to_owned(),
                verified_at: rate.effective_at,
                cache_write_policy: CacheWritePolicy::NotApplicable,
                counter_semantics: CounterSemantics::Disjoint,
            })
            .await
            .unwrap();
        Mock::given(method("POST"))
            .and(path("/internal/amalgament/credits/reserve"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "unbilled": true,
                "organizationId": Uuid::from_u128(0x0e9),
            })))
            .mount(&platform)
            .await;
        Mock::given(method("POST"))
            .and(path("/internal/amalgament/staff/check"))
            .and(body_json(
                serde_json::json!({ "userId": template.user.as_ref() }),
            ))
            .respond_with(staff)
            .mount(&platform)
            .await;
        for never in [
            "/internal/amalgament/credits/arm",
            "/internal/amalgament/credits/release",
            "/internal/amalgament/credits/settle",
        ] {
            Mock::given(method("POST"))
                .and(path(never))
                .respond_with(ResponseTemplate::new(500))
                .expect(0)
                .mount(&platform)
                .await;
        }
        let funding = PgPlatformFunding::new(
            pool.clone(),
            Arc::new(AuthServiceClient::new(
                "test-key".to_owned(),
                platform.uri(),
            )),
        );
        Self {
            platform,
            funding,
            journal,
            rate,
            template,
        }
    }

    /// A prepared attempt of a new run.
    async fn attempt(&self) -> BeginInvocation {
        let request = BeginInvocation {
            run_id: RunId::new(),
            invocation_id: InvocationId::new(),
            ..self.template.clone()
        };
        self.journal
            .prepare(request.clone(), self.rate.clone())
            .await
            .unwrap();
        request
    }
}

fn staff_answer(cap_micros: u64) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "staff": true,
        "platformUserId": STAFF_PLATFORM_USER,
        "dailyCapMicros": cap_micros.to_string(),
    }))
}

/// Pending and settled prepaid AI of the staff member, summed over days.
async fn staff_cost(pool: &PgPool) -> (i64, i64) {
    sqlx::query_as(
        r#"SELECT COALESCE(SUM(pending_ai_micros), 0)::bigint, COALESCE(SUM(prepaid_ai_micros), 0)::bigint
           FROM amalgament_staff_cost_day WHERE platform_user_id = $1"#,
    )
    .bind(STAFF_PLATFORM_USER)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn funding_rows(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM ai_platform_attempt_funding")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Listed staff under their cap: the platform's unbilled answer is confirmed
/// by the staff check, the attempt's maximum is held as pending staff cost,
/// and the attempt is recorded unbilled with nothing armed on the platform.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn listed_staff_run_unbilled_within_their_cap(pool: PgPool) {
    let host = StaffHost::new(&pool, staff_answer(100)).await;
    let request = host.attempt().await;
    let (first, replay) = tokio::join!(
        host.funding.authorize(request.clone(), host.rate.clone()),
        host.funding.authorize(request.clone(), host.rate.clone()),
    );
    let first = first.unwrap();
    assert_eq!(first, replay.unwrap());
    assert_eq!(staff_cost(&pool).await, (11, 0), "the maximum is held once");
    let (amount, staff, reservation): (i64, Option<Uuid>, Uuid) = sqlx::query_as(
        "SELECT amount_minor, staff_platform_user_id, reservation_id FROM ai_platform_attempt_funding WHERE invocation_id = $1",
    )
    .bind(request.invocation_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(amount, 0);
    assert_eq!(staff, Some(STAFF_PLATFORM_USER));
    assert_eq!(first.id.as_uuid(), reservation);
    host.platform.verify().await;
}

/// An attempt that would take the day past the cap is refused and holds
/// nothing; one that fits exactly still runs.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn listed_staff_over_their_cap_are_refused(pool: PgPool) {
    let host = StaffHost::new(&pool, staff_answer(21)).await;
    let first = host.attempt().await;
    host.funding
        .authorize(first, host.rate.clone())
        .await
        .unwrap();
    let second = host.attempt().await;
    assert!(matches!(
        host.funding
            .authorize(second.clone(), host.rate.clone())
            .await,
        Err(FinancialError::FundingDenied)
    ));
    assert_eq!(staff_cost(&pool).await, (11, 0));
    assert_eq!(
        funding_rows(&pool).await,
        1,
        "a refused attempt stores nothing"
    );
    // Room for exactly one more at a cap of 22.
    let host = StaffHost::new(&pool, staff_answer(22)).await;
    let third = host.attempt().await;
    host.funding
        .authorize(third, host.rate.clone())
        .await
        .unwrap();
    assert_eq!(staff_cost(&pool).await, (22, 0));
    host.platform.verify().await;
}

/// Many attempts race for the last room under the cap: exactly the ones that
/// fit are held, and pending staff cost never passes the cap.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn concurrent_staff_holds_never_pass_the_cap(pool: PgPool) {
    let host = StaffHost::new(&pool, staff_answer(5 * 11)).await;
    let mut attempts = Vec::new();
    for _ in 0..16 {
        attempts.push(host.attempt().await);
    }
    let mut racing = tokio::task::JoinSet::new();
    for request in attempts {
        let funding = PgPlatformFunding::new(
            pool.clone(),
            Arc::new(AuthServiceClient::new(
                "test-key".to_owned(),
                host.platform.uri(),
            )),
        );
        let rate = host.rate.clone();
        racing.spawn(async move { funding.authorize(request, rate).await });
    }
    let results = racing.join_all().await;
    let held = results.iter().filter(|result| result.is_ok()).count();
    assert_eq!(held, 5, "{results:?}");
    assert!(
        results
            .iter()
            .all(|result| matches!(result, Ok(_) | Err(FinancialError::FundingDenied)))
    );
    assert_eq!(staff_cost(&pool).await, (5 * 11, 0));
    assert_eq!(funding_rows(&pool).await, 5);
    host.platform.verify().await;
}

/// Settlement replaces the held maximum with the attempt's measured cost on
/// the same day, charges the platform nothing, and a replay moves nothing.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn settling_an_unbilled_attempt_records_its_cost_and_frees_its_hold(pool: PgPool) {
    let host = StaffHost::new(&pool, staff_answer(100)).await;
    let request = host.attempt().await;
    let authorization = host
        .funding
        .authorize(request.clone(), host.rate.clone())
        .await
        .unwrap();
    let admission = AuthorizedInvocation {
        request: request.clone(),
        rate: host.rate.clone(),
        funding: authorization,
    };
    host.journal.admit(admission.clone()).await.unwrap();
    let usage = TrustedTokenUsage::from_disjoint(7, 1, 0, 0, 0);
    let record = InvocationRecord {
        admission,
        state: InvocationState::Priced {
            evidence: FinalizeInvocation {
                invocation_id: request.invocation_id,
                occurred_at: request.occurred_at,
                provider_request_id: None,
                outcome: ProviderOutcome::Succeeded,
                usage: UsageEvidence::Reported(usage),
            },
            public_usage: host.rate.tokens.price(usage).unwrap(),
        },
    };
    host.journal.finish(record.clone()).await.unwrap();
    assert_eq!(
        host.funding.finalize(record).await.unwrap(),
        FundingHandoff::Deferred
    );
    assert!(host.funding.close_run(request.run_id).await.unwrap());
    assert_eq!(
        host.funding
            .settle_closed_run(request.run_id)
            .await
            .unwrap(),
        Some(0)
    );
    assert_eq!(
        host.funding
            .settle_closed_run(request.run_id)
            .await
            .unwrap(),
        Some(0)
    );
    assert_eq!(staff_cost(&pool).await, (0, 8));
    let charged: Option<i64> = sqlx::query_scalar(
        "SELECT charged_minor FROM ai_platform_attempt_funding WHERE invocation_id = $1 AND settled_at IS NOT NULL",
    )
    .bind(request.invocation_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(charged, Some(0));
    let acknowledged: bool = sqlx::query_scalar(
        "SELECT funding_acknowledged FROM ai_financial_invocation WHERE invocation_id = $1",
    )
    .bind(request.invocation_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(acknowledged);
    host.platform.verify().await;
}

/// An attempt never admitted to the journal (the host stopped before the
/// provider) frees its pending staff cost when its run is closed and settled,
/// and the orphan sweep does the same for a run whose host died.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn release_and_the_orphan_sweep_free_pending_staff_cost(pool: PgPool) {
    let host = StaffHost::new(&pool, staff_answer(100)).await;
    let released = host.attempt().await;
    host.funding
        .authorize(released.clone(), host.rate.clone())
        .await
        .unwrap();
    let orphan = host.attempt().await;
    host.funding
        .authorize(orphan.clone(), host.rate.clone())
        .await
        .unwrap();
    assert_eq!(staff_cost(&pool).await, (22, 0));

    assert!(host.funding.close_run(released.run_id).await.unwrap());
    assert_eq!(
        host.funding
            .settle_closed_run(released.run_id)
            .await
            .unwrap(),
        Some(0)
    );
    assert_eq!(staff_cost(&pool).await, (11, 0));

    // The orphan's host died: age its hold past the scan's hour.
    let mut conn = pool.acquire().await.unwrap();
    for statement in [
        "ALTER TABLE ai_platform_attempt_funding DISABLE TRIGGER ai_platform_attempt_funding_immutable",
        "UPDATE ai_platform_attempt_funding SET created_at = now() - interval '2 hours' WHERE settled_at IS NULL",
        "ALTER TABLE ai_platform_attempt_funding ENABLE TRIGGER ai_platform_attempt_funding_immutable",
    ] {
        sqlx::query(statement).execute(&mut *conn).await.unwrap();
    }
    drop(conn);
    assert_eq!(
        host.funding.pending_orphaned_runs(10).await.unwrap(),
        vec![orphan.run_id]
    );
    assert!(host.funding.close_run(orphan.run_id).await.unwrap());
    assert_eq!(
        host.funding.settle_closed_run(orphan.run_id).await.unwrap(),
        Some(0)
    );
    assert_eq!(
        host.funding.settle_closed_run(orphan.run_id).await.unwrap(),
        Some(0)
    );
    assert_eq!(staff_cost(&pool).await, (0, 0));
    let releases: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_platform_attempt_release")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(releases, 2);
    assert!(
        host.funding
            .pending_orphaned_runs(10)
            .await
            .unwrap()
            .is_empty()
    );
    host.platform.verify().await;
}

/// An admitted unbilled attempt whose provider outcome is unknown counts its
/// reserved maximum as staff cost: it is ours to pay, and nothing smaller is
/// known.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_unknown_unbilled_outcome_counts_its_maximum(pool: PgPool) {
    let host = StaffHost::new(&pool, staff_answer(100)).await;
    let request = host.attempt().await;
    let authorization = host
        .funding
        .authorize(request.clone(), host.rate.clone())
        .await
        .unwrap();
    let admission = AuthorizedInvocation {
        request: request.clone(),
        rate: host.rate.clone(),
        funding: authorization,
    };
    host.journal.admit(admission.clone()).await.unwrap();
    host.journal
        .finish(InvocationRecord {
            admission,
            state: InvocationState::Unresolved {
                evidence: FinalizeInvocation {
                    invocation_id: request.invocation_id,
                    occurred_at: request.occurred_at,
                    provider_request_id: None,
                    outcome: ProviderOutcome::Unknown,
                    usage: UsageEvidence::Missing(UnresolvedReason::Interrupted),
                },
            },
        })
        .await
        .unwrap();
    assert!(host.funding.close_run(request.run_id).await.unwrap());
    assert_eq!(
        host.funding
            .settle_closed_run(request.run_id)
            .await
            .unwrap(),
        Some(0)
    );
    assert_eq!(staff_cost(&pool).await, (0, 11));
    host.platform.verify().await;
}

/// The platform's unbilled answer alone never runs AI: a person the staff
/// check does not list is refused, and a staff check that cannot answer, or
/// answers staff without a budget, refuses too. Nothing is held or stored.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_unbilled_answer_without_confirmed_staff_is_refused(pool: PgPool) {
    for (staff, denied) in [
        (
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "staff": false })),
            true,
        ),
        (ResponseTemplate::new(503), false),
        (
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "staff": true })),
            false,
        ),
    ] {
        let host = StaffHost::new(&pool, staff).await;
        let request = host.attempt().await;
        let refused = host
            .funding
            .authorize(request, host.rate.clone())
            .await
            .unwrap_err();
        if denied {
            assert!(
                matches!(refused, FinancialError::FundingDenied),
                "{refused:?}"
            );
        } else {
            assert!(
                matches!(refused, FinancialError::Infrastructure(_)),
                "{refused:?}"
            );
        }
        host.platform.verify().await;
    }
    assert_eq!(staff_cost(&pool).await, (0, 0));
    assert_eq!(funding_rows(&pool).await, 0);
}

/// A platform that keeps one organization's balance and holds by the
/// platform's rules, for runs of many attempts: a hold is the attempt's
/// bound at the test ledger's price, refused (402) past the available balance; a
/// trim only lowers; settlement charges the message's floor price, which
/// its holds must cover. `trims` false is a platform without the trim route.
struct LedgerPlatform {
    trims: bool,
    state: std::sync::Mutex<Ledger>,
}

#[derive(Default)]
struct Ledger {
    balance: u64,
    /// reservation id -> (attempt id, amount in cents)
    holds: BTreeMap<String, (String, u64)>,
    refused: u32,
    /// Every trim asked for, lowered or not.
    trim_calls: u32,
    trimmed: u32,
    released: u32,
    most_held: u64,
    charged: u64,
    /// With a limit, a reserve is refused busy while this many holds are
    /// untrimmed (an organization that never bought credit).
    in_flight_limit: Option<usize>,
    /// Reservation ids not yet trimmed, settled or released.
    untrimmed: std::collections::BTreeSet<String>,
}

/// The test ledger's price in cents for a provider cost (a test value).
fn floor_minor(cost_micros: u64) -> u64 {
    (cost_micros * 10_000)
        .div_ceil(4_560)
        .div_ceil(10_000)
        .max(1)
}

impl Ledger {
    fn held(&self) -> u64 {
        self.holds.values().map(|(_, amount)| amount).sum()
    }
}

impl wiremock::Respond for LedgerPlatform {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        let text = |key: &str| body[key].as_str().unwrap().to_owned();
        let micros = |value: &serde_json::Value| value.as_str().unwrap().parse::<u64>().unwrap();
        let mut ledger = self.state.lock().unwrap();
        match request.url.path() {
            "/internal/amalgament/credits/reserve" => {
                if ledger
                    .in_flight_limit
                    .is_some_and(|limit| ledger.untrimmed.len() >= limit)
                {
                    ledger.refused += 1;
                    return ResponseTemplate::new(402)
                        .set_body_json(serde_json::json!({ "code": "ai_busy" }));
                }
                let amount = floor_minor(micros(&body["maxProviderCostMicros"]));
                if ledger.held() + amount > ledger.balance {
                    ledger.refused += 1;
                    return ResponseTemplate::new(402);
                }
                let reservation_id = Uuid::now_v7().to_string();
                ledger
                    .holds
                    .insert(reservation_id.clone(), (text("attemptId"), amount));
                ledger.untrimmed.insert(reservation_id.clone());
                let held = ledger.held();
                ledger.most_held = ledger.most_held.max(held);
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "organizationId": ORGANIZATION,
                    "reservationId": reservation_id,
                    "amountMinor": amount,
                    "replayed": false,
                }))
            }
            "/internal/amalgament/credits/arm" => {
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"armed": true}))
            }
            "/internal/amalgament/credits/trim" if self.trims => {
                ledger.trim_calls += 1;
                ledger.untrimmed.remove(&text("reservationId"));
                let target = floor_minor(micros(&body["attempt"]["providerCostMicros"]));
                let reservation_id = text("reservationId");
                let Some((attempt, amount)) = ledger.holds.get_mut(&reservation_id) else {
                    return ResponseTemplate::new(409);
                };
                assert_eq!(*attempt, text("attemptId"), "trim names the hold's attempt");
                let trimmed = target < *amount;
                if trimmed {
                    *amount = target;
                }
                let amount = *amount;
                if trimmed {
                    ledger.trimmed += 1;
                }
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "amountMinor": amount.to_string(), "trimmed": trimmed,
                }))
            }
            "/internal/amalgament/credits/release" => {
                ledger.holds.remove(&text("reservationId"));
                ledger.released += 1;
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"released": true}))
            }
            "/internal/amalgament/credits/settle" => {
                let price = floor_minor(micros(&body["message"]["providerCostMicros"]));
                let mut covered = 0;
                for id in body["reservationIds"].as_array().unwrap() {
                    let (_, amount) = ledger.holds.remove(id.as_str().unwrap()).unwrap();
                    covered += amount;
                }
                assert!(covered >= price, "holds {covered} cover the price {price}");
                ledger.balance -= price;
                ledger.charged += price;
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "chargedMinor": price.to_string(), "replayed": false,
                }))
            }
            _ => ResponseTemplate::new(404),
        }
    }
}

const ORGANIZATION: Uuid = Uuid::from_u128(0x0a9a_0000_0000_7000_8000_0000_0000_0040);

/// A billed agent run on the release-4 attempt bound: 232,000 tokens at
/// $3/M in and $15/M out, about $0.84 and 185 credits held per attempt.
struct BilledRun {
    funding: PgPlatformFunding,
    journal: PgFinancialUsageRepo,
    rate: RateSnapshot,
    run_id: RunId,
    ledger: Arc<LedgerPlatform>,
    _platform: MockServer,
}

impl BilledRun {
    async fn start(pool: &PgPool, balance: u64, trims: bool) -> Self {
        let platform = MockServer::start().await;
        let ledger = Arc::new(LedgerPlatform {
            trims,
            state: std::sync::Mutex::new(Ledger {
                balance,
                ..Ledger::default()
            }),
        });
        Mock::given(method("POST"))
            .respond_with(SharedLedger(ledger.clone()))
            .mount(&platform)
            .await;
        let model = ProviderModel::new("anthropic", "claude-test").unwrap();
        let rate = RateSnapshot {
            version: RateVersion::new(),
            model: model.clone(),
            effective_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
            tokens: TokenRates {
                input: 3_000_000,
                output: 15_000_000,
                cache_read: 0,
                cache_write: 0,
                reasoning: 0,
            },
        };
        let journal = PgFinancialUsageRepo::new(pool.clone());
        journal
            .publish(RatePublication {
                snapshot: rate.clone(),
                provider_tokens: rate.tokens,
                supplier_fee_bps: 0,
                valid_until: rate.effective_at + chrono::Duration::days(1),
                source: "test-only-rate".to_owned(),
                verified_at: rate.effective_at,
                cache_write_policy: CacheWritePolicy::NotApplicable,
                counter_semantics: CounterSemantics::Disjoint,
            })
            .await
            .unwrap();
        Self {
            funding: PgPlatformFunding::new(
                pool.clone(),
                Arc::new(AuthServiceClient::new(
                    "test-key".to_owned(),
                    platform.uri(),
                )),
            ),
            journal,
            rate,
            run_id: RunId::new(),
            ledger,
            _platform: platform,
        }
    }

    fn request(&self) -> BeginInvocation {
        BeginInvocation {
            run_id: self.run_id,
            invocation_id: InvocationId::new(),
            user: MacroUserIdStr::try_from("macro|billed@example.invalid".to_owned()).unwrap(),
            feature: AiFeature::Chat,
            entity: None,
            model: self.rate.model.clone(),
            occurred_at: self.rate.effective_at,
            token_budget: TrustedTokenUsage::from_disjoint(220_000, 12_000, 0, 0, 0),
            worst_case: TrustedTokenUsage::from_disjoint(220_000, 12_000, 0, 0, 0),
        }
    }

    /// Fund and admit one attempt, as a host does before its provider call.
    async fn admit(&self) -> FinancialResult<AuthorizedInvocation> {
        let request = self.request();
        self.journal
            .prepare(request.clone(), self.rate.clone())
            .await?;
        let funding = self
            .funding
            .authorize(request.clone(), self.rate.clone())
            .await?;
        let admission = AuthorizedInvocation {
            request,
            rate: self.rate.clone(),
            funding,
        };
        self.journal.admit(admission.clone()).await?;
        Ok(admission)
    }

    /// Record the attempt's usage and hand it to funding, as metering does.
    async fn finish(&self, admission: AuthorizedInvocation, usage: TrustedTokenUsage) {
        let record = InvocationRecord {
            state: InvocationState::Priced {
                evidence: FinalizeInvocation {
                    invocation_id: admission.request.invocation_id,
                    occurred_at: admission.request.occurred_at,
                    provider_request_id: None,
                    outcome: ProviderOutcome::Succeeded,
                    usage: UsageEvidence::Reported(usage),
                },
                public_usage: self.rate.tokens.price(usage).unwrap(),
            },
            admission,
        };
        self.journal.finish(record.clone()).await.unwrap();
        assert_eq!(
            self.funding.finalize(record).await.unwrap(),
            FundingHandoff::Deferred
        );
    }

    /// Record an attempt that errored with no usage, as metering does.
    async fn fail(&self, admission: AuthorizedInvocation) {
        let record = InvocationRecord {
            state: InvocationState::Unresolved {
                evidence: FinalizeInvocation {
                    invocation_id: admission.request.invocation_id,
                    occurred_at: admission.request.occurred_at,
                    provider_request_id: None,
                    outcome: ProviderOutcome::Failed,
                    usage: UsageEvidence::Missing(UnresolvedReason::UsageNotReported),
                },
            },
            admission,
        };
        self.journal.finish(record.clone()).await.unwrap();
        assert_eq!(
            self.funding.finalize(record).await.unwrap(),
            FundingHandoff::Deferred
        );
    }

    fn ledger(&self) -> std::sync::MutexGuard<'_, Ledger> {
        self.ledger.state.lock().unwrap()
    }
}

struct SharedLedger(Arc<LedgerPlatform>);

impl wiremock::Respond for SharedLedger {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        wiremock::Respond::respond(&*self.0, request)
    }
}

/// About 12 credits of use per call: 15,000 tokens in, 500 out.
fn call_usage() -> TrustedTokenUsage {
    TrustedTokenUsage::from_disjoint(15_000, 500, 0, 0, 0)
}

/// Release 4: every attempt kept its worst-case hold until the run settled,
/// so a $10 balance ran out of room at the sixth model call.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn without_trims_a_ten_dollar_balance_stops_at_the_sixth_call(pool: PgPool) {
    let run = BilledRun::start(&pool, 1_000, false).await;
    for _ in 0..5 {
        let admission = run.admit().await.unwrap();
        run.finish(admission, call_usage()).await;
    }
    assert!(matches!(
        run.admit().await,
        Err(FinancialError::InsufficientCredit)
    ));
    assert_eq!(run.ledger().held(), 5 * 185);
}

/// Each finished attempt's hold is lowered to what it used, so a 40-call
/// turn runs on a $10 balance and settles once, its holds covering the
/// price, with every trim recorded and every hold closed.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_forty_call_turn_runs_on_a_ten_dollar_balance(pool: PgPool) {
    let run = BilledRun::start(&pool, 1_000, true).await;
    for _ in 0..40 {
        let admission = run.admit().await.unwrap();
        run.finish(admission, call_usage()).await;
    }
    {
        let ledger = run.ledger();
        assert_eq!(ledger.refused, 0);
        assert_eq!(ledger.trimmed, 40);
        assert_eq!(ledger.held(), 40 * 12);
        // Never more than the finished calls plus one worst case.
        assert!(ledger.most_held <= 39 * 12 + 185);
    }
    let trimmed: Vec<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT amount_minor, trimmed_minor FROM ai_platform_attempt_funding WHERE run_id = $1",
    )
    .bind(run.run_id.as_uuid())
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(trimmed.len(), 40);
    assert!(trimmed.iter().all(|row| *row == (185, Some(12))));

    assert!(run.funding.close_run(run.run_id).await.unwrap());
    let charged = run.funding.settle_closed_run(run.run_id).await.unwrap();
    // 40 x 52,500 micros = $2.10 of provider cost, 461 credits at the floor.
    assert_eq!(charged, Some(461));
    assert_eq!(
        run.funding.settle_closed_run(run.run_id).await.unwrap(),
        charged
    );
    let ledger = run.ledger();
    assert_eq!(ledger.held(), 0);
    assert_eq!(ledger.balance, 1_000 - 461);
    let shares: i64 = sqlx::query_scalar(
        "SELECT sum(charged_minor)::BIGINT FROM ai_platform_attempt_funding WHERE run_id = $1",
    )
    .bind(run.run_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(shares, 461, "each hold records its share of the charge");
}

/// A host that dies mid-turn leaves trimmed holds, one attempt it admitted
/// but never finished, and one hold it never admitted. Recovery settles the
/// trimmed and lost attempts, writes off the lost one at its original hold,
/// releases the unadmitted one, and leaves nothing held.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_turn_that_dies_mid_way_settles_its_trimmed_holds(pool: PgPool) {
    let run = BilledRun::start(&pool, 1_000, true).await;
    for _ in 0..3 {
        let admission = run.admit().await.unwrap();
        run.finish(admission, call_usage()).await;
    }
    // Admitted, then the process died before any provider evidence.
    run.admit().await.unwrap();
    // Funded and armed, never admitted to the journal.
    let unadmitted = run.request();
    run.journal
        .prepare(unadmitted.clone(), run.rate.clone())
        .await
        .unwrap();
    run.funding
        .authorize(unadmitted, run.rate.clone())
        .await
        .unwrap();
    assert_eq!(run.ledger().held(), 3 * 12 + 2 * 185);

    // An hour later the orphan scan finds the run.
    let mut conn = pool.acquire().await.unwrap();
    for statement in [
        "ALTER TABLE ai_platform_attempt_funding DISABLE TRIGGER ai_platform_attempt_funding_immutable",
        "UPDATE ai_platform_attempt_funding SET created_at = now() - interval '2 hours'",
        "ALTER TABLE ai_platform_attempt_funding ENABLE TRIGGER ai_platform_attempt_funding_immutable",
    ] {
        sqlx::query(statement).execute(&mut *conn).await.unwrap();
    }
    drop(conn);
    assert_eq!(
        run.funding.pending_orphaned_runs(10).await.unwrap(),
        vec![run.run_id]
    );
    run.funding.close_run(run.run_id).await.unwrap();
    let charged = run.funding.settle_closed_run(run.run_id).await.unwrap();
    // The three finished calls only: 157,500 micros, 35 credits.
    assert_eq!(charged, Some(35));
    {
        let ledger = run.ledger();
        assert_eq!(ledger.held(), 0, "every hold settled or released");
        assert_eq!(ledger.released, 1);
        assert_eq!(ledger.balance, 1_000 - 35);
    }
    let (rows, forgone): (i64, Option<i64>) = sqlx::query_as(
        "SELECT count(*), max(forgone_minor) FROM ai_platform_attempt_write_off WHERE run_id = $1",
    )
    .bind(run.run_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (rows, forgone),
        (1, Some(185)),
        "the lost attempt is written off at its untrimmed hold"
    );
    assert!(
        run.funding
            .pending_orphaned_runs(10)
            .await
            .unwrap()
            .is_empty()
    );
}

/// A failed trim leaves the hold where it was and the run going: a high
/// hold only keeps balance held until settlement, never charges more.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_failed_trim_leaves_the_hold_and_the_run_going(pool: PgPool) {
    let run = BilledRun::start(&pool, 1_000, false).await;
    let admission = run.admit().await.unwrap();
    run.finish(admission, call_usage()).await;
    let trimmed: Option<i64> = sqlx::query_scalar(
        "SELECT trimmed_minor FROM ai_platform_attempt_funding WHERE run_id = $1",
    )
    .bind(run.run_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(trimmed, None);
    assert!(run.admit().await.is_ok());
}

/// The recorded trim only falls, stays positive, never applies to an
/// unbilled staff attempt and is fixed once settled.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_recorded_trim_only_falls(pool: PgPool) {
    let run = BilledRun::start(&pool, 1_000, true).await;
    let admission = run.admit().await.unwrap();
    let id = admission.request.invocation_id.as_uuid();
    run.finish(admission, call_usage()).await;
    let set = |value: i64| {
        sqlx::query(
            "UPDATE ai_platform_attempt_funding SET trimmed_minor = $2 WHERE invocation_id = $1",
        )
        .bind(id)
        .bind(value)
    };
    assert!(set(13).execute(&pool).await.is_err(), "raised");
    assert!(set(0).execute(&pool).await.is_err(), "zero");
    assert!(
        sqlx::query(
            "UPDATE ai_platform_attempt_funding SET trimmed_minor = NULL WHERE invocation_id = $1"
        )
        .bind(id)
        .execute(&pool)
        .await
        .is_err(),
        "cleared"
    );
    set(11).execute(&pool).await.unwrap();
    run.funding.close_run(run.run_id).await.unwrap();
    run.funding.settle_closed_run(run.run_id).await.unwrap();
    assert!(set(10).execute(&pool).await.is_err(), "after settlement");

    let staff_request = run.request();
    run.journal
        .prepare(staff_request.clone(), run.rate.clone())
        .await
        .unwrap();
    let staff = staff_request.invocation_id.as_uuid();
    sqlx::query(
        r#"INSERT INTO ai_platform_attempt_funding
           (invocation_id, run_id, organization_id, reservation_id, amount_minor,
            maximum_public_usage, max_provider_cost_micros, max_tokens,
            staff_platform_user_id, staff_day)
           VALUES ($1, $2, $3, $4, 0, 1, 1, 1, $5, CURRENT_DATE)"#,
    )
    .bind(staff)
    .bind(run.run_id.as_uuid())
    .bind(ORGANIZATION)
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        sqlx::query(
            "UPDATE ai_platform_attempt_funding SET trimmed_minor = 1 WHERE invocation_id = $1"
        )
        .bind(staff)
        .execute(&pool)
        .await
        .is_err(),
        "staff attempt"
    );
}

/// One attempt held against a platform answering `reserve` and settling at
/// `charged`, finished with measured usage and settled. Returns the
/// authorization result, the stored hold and what settlement reported.
async fn shortfall_attempt(
    pool: PgPool,
    reserve: serde_json::Value,
    charged: &str,
) -> (
    FinancialResult<FundingAuthorization>,
    Option<i64>,
    Option<u64>,
) {
    let platform = MockServer::start().await;
    let organization_id = Uuid::now_v7();
    let reservation_id = Uuid::now_v7();
    let request = BeginInvocation {
        run_id: RunId::new(),
        invocation_id: InvocationId::new(),
        user: MacroUserIdStr::try_from("macro|shortfall@example.invalid".to_owned()).unwrap(),
        feature: AiFeature::Chat,
        entity: None,
        model: ProviderModel::new("anthropic", "claude-test").unwrap(),
        occurred_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
        token_budget: TrustedTokenUsage::from_disjoint(500_000, 32_000, 0, 0, 0),
        worst_case: TrustedTokenUsage::from_disjoint(500_000, 32_000, 0, 0, 0),
    };
    let rate = RateSnapshot {
        version: RateVersion::new(),
        model: request.model.clone(),
        effective_at: request.occurred_at,
        tokens: TokenRates {
            input: 3_000_000,
            output: 15_000_000,
            cache_read: 0,
            cache_write: 0,
            reasoning: 0,
        },
    };
    let journal = PgFinancialUsageRepo::new(pool.clone());
    journal
        .publish(RatePublication {
            snapshot: rate.clone(),
            provider_tokens: rate.tokens,
            supplier_fee_bps: 0,
            valid_until: rate.effective_at + chrono::Duration::days(1),
            source: "test-only-rate".to_owned(),
            verified_at: rate.effective_at,
            cache_write_policy: CacheWritePolicy::NotApplicable,
            counter_semantics: CounterSemantics::Disjoint,
        })
        .await
        .unwrap();
    journal
        .prepare(request.clone(), rate.clone())
        .await
        .unwrap();
    let mut answer = reserve;
    answer["organizationId"] = serde_json::json!(organization_id);
    answer["reservationId"] = serde_json::json!(reservation_id);
    answer["replayed"] = serde_json::json!(false);
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/reserve"))
        .and(wiremock::matchers::body_partial_json(
            serde_json::json!({ "allowShortfall": true }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(answer))
        .expect(1)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/arm"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"armed": true})))
        .mount(&platform)
        .await;
    // No trim route: a trim is best effort, and the hold stays as held.
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/settle"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "chargedMinor": charged, "replayed": false,
        })))
        .mount(&platform)
        .await;
    let funding = PgPlatformFunding::new(
        pool.clone(),
        Arc::new(AuthServiceClient::new(
            "test-key".to_owned(),
            platform.uri(),
        )),
    );
    let authorization = funding.authorize(request.clone(), rate.clone()).await;
    let held: Option<i64> = sqlx::query_scalar(
        "SELECT amount_minor FROM ai_platform_attempt_funding WHERE invocation_id = $1",
    )
    .bind(request.invocation_id.as_uuid())
    .fetch_optional(&pool)
    .await
    .unwrap();
    let funding_authorization = match authorization {
        Ok(authorization) => authorization,
        Err(error) => return (Err(error), held, None),
    };
    let admission = AuthorizedInvocation {
        request: request.clone(),
        rate: rate.clone(),
        funding: funding_authorization.clone(),
    };
    journal.admit(admission.clone()).await.unwrap();
    // The prompt was far smaller than its bound, but more than the hold.
    let usage = TrustedTokenUsage::from_disjoint(300_000, 2_000, 0, 0, 0);
    let record = InvocationRecord {
        state: InvocationState::Priced {
            evidence: FinalizeInvocation {
                invocation_id: request.invocation_id,
                occurred_at: request.occurred_at,
                provider_request_id: None,
                outcome: ProviderOutcome::Succeeded,
                usage: UsageEvidence::Reported(usage),
            },
            public_usage: rate.tokens.price(usage).unwrap(),
        },
        admission,
    };
    journal.finish(record.clone()).await.unwrap();
    funding.finalize(record).await.unwrap();
    assert!(funding.close_run(request.run_id).await.unwrap());
    let settled = funding.settle_closed_run(request.run_id).await.unwrap();
    // A replay reports the same charge.
    assert_eq!(
        funding.settle_closed_run(request.run_id).await.unwrap(),
        settled
    );
    platform.verify().await;
    (Ok(funding_authorization), held, settled)
}

/// A platform that holds the quote into the organization's negative cap
/// funds the attempt: the hold stored is the platform's, and settlement sends
/// the measured usage and takes the platform's charge, up to its room.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_hold_into_the_negative_cap_funds_and_settles_the_platform_charge(pool: PgPool) {
    let (authorization, held, settled) = shortfall_attempt(
        pool,
        serde_json::json!({ "amountMinor": 1000, "quotedAmountMinor": "1000" }),
        "600",
    )
    .await;
    assert!(authorization.is_ok(), "{authorization:?}");
    assert_eq!(held, Some(1000));
    assert_eq!(settled, Some(600));
}

/// An older platform ignores the shortfall flag and holds the quote with no
/// quote in its answer: the attempt runs as before.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_older_platform_without_shortfall_still_funds(pool: PgPool) {
    let (authorization, held, settled) =
        shortfall_attempt(pool, serde_json::json!({ "amountMinor": 1000 }), "200").await;
    assert!(authorization.is_ok(), "{authorization:?}");
    assert_eq!(held, Some(1000));
    assert_eq!(settled, Some(200));
}

/// An attempt that errored after it was armed is still trimmed, with a zero
/// line, so the platform never counts it as in flight.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_errored_attempt_is_still_trimmed(pool: PgPool) {
    let run = BilledRun::start(&pool, 1_000, true).await;
    let admission = run.admit().await.unwrap();
    run.fail(admission).await;
    let ledger = run.ledger();
    assert_eq!(ledger.trim_calls, 1);
    assert_eq!(ledger.held(), 1, "trimmed to the floor of nothing");
}

/// Every event's message and fields.
#[derive(Clone, Default)]
struct Events(Arc<std::sync::Mutex<Vec<String>>>);

struct Fields(String);

impl tracing::field::Visit for Fields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!(" {}={value:?}", field.name()));
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Events {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let mut fields = Fields(event.metadata().level().to_string());
        event.record(&mut fields);
        self.0.lock().unwrap().push(fields.0);
    }
}

/// Usage past the hold is still sent as a trim, with the real line, and
/// `ai_hold_overrun` is logged first; a platform that does not raise the
/// hold leaves it as it was.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn usage_over_the_hold_is_trimmed_and_logged(pool: PgPool) {
    use tracing_subscriber::layer::SubscriberExt as _;
    let events = Events::default();
    let _guard =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(events.clone()));
    let run = BilledRun::start(&pool, 1_000, true).await;
    let admission = run.admit().await.unwrap();
    // The hold is 220,000 in and 12,000 out; the call used more of both.
    run.finish(
        admission,
        TrustedTokenUsage::from_disjoint(300_000, 20_000, 0, 0, 0),
    )
    .await;
    {
        let ledger = run.ledger();
        assert_eq!(ledger.trim_calls, 1);
        assert_eq!(ledger.trimmed, 0);
        assert_eq!(
            ledger.held(),
            185,
            "not raised by a platform that only lowers"
        );
    }
    let logged = events.0.lock().unwrap();
    let overrun = logged
        .iter()
        .find(|event| event.contains("ai_hold_overrun"))
        .unwrap_or_else(|| panic!("{logged:?}"));
    assert!(overrun.starts_with("INFO"), "{overrun}");
    assert!(overrun.contains("held_cost_micros=840000"), "{overrun}");
    assert!(overrun.contains("actual_cost_micros=1200000"), "{overrun}");
}

/// Every finished attempt is trimmed, so an organization that never bought
/// credit (two calls in flight at most) is never blocked by attempts that
/// ended: one errored with no usage (trimmed at zero) and one cut off
/// unreported (trimmed at its worst case) leave room for the next. A third
/// call while two are in flight is refused busy.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn ended_attempts_never_hold_a_call_slot(pool: PgPool) {
    let run = BilledRun::start(&pool, 100_000, true).await;
    run.ledger().in_flight_limit = Some(2);
    let errored = run.admit().await.unwrap();
    run.fail(errored).await;
    let cut = run.admit().await.unwrap();
    let record = InvocationRecord {
        state: InvocationState::Unresolved {
            evidence: FinalizeInvocation {
                invocation_id: cut.request.invocation_id,
                occurred_at: cut.request.occurred_at,
                provider_request_id: None,
                outcome: ProviderOutcome::Unknown,
                usage: UsageEvidence::Missing(UnresolvedReason::UsageNotReported),
            },
        },
        admission: cut,
    };
    run.journal.finish(record.clone()).await.unwrap();
    run.funding.finalize(record).await.unwrap();
    assert_eq!(run.ledger().trim_calls, 2);
    // Both ended attempts are trimmed: two more may run at once.
    let first = run.admit().await.unwrap();
    let _second = run.admit().await.unwrap();
    // A third while two are in flight is refused busy.
    assert!(matches!(run.admit().await, Err(FinancialError::Busy)));
    run.finish(first, call_usage()).await;
    assert!(run.admit().await.is_ok(), "a trim frees a slot");
}

/// An attempt cut off after it was sent, with no usage reported, is charged
/// its worst case (its prompt's bytes at the dearest prompt rate and its wire
/// output limit), not its realistic hold. Claude Sonnet 5.5 with a 150,000
/// token prompt, 145,000 of it cached: held about $0.109, charged $0.695.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_cut_stream_is_charged_its_worst_case(pool: PgPool) {
    let platform = MockServer::start().await;
    let organization_id = Uuid::now_v7();
    let reservation_id = Uuid::now_v7();
    let request = BeginInvocation {
        run_id: RunId::new(),
        invocation_id: InvocationId::new(),
        user: MacroUserIdStr::try_from("macro|cut@example.invalid".to_owned()).unwrap(),
        feature: AiFeature::Chat,
        entity: None,
        model: ProviderModel::new("vercel", "anthropic/claude-sonnet-5.5").unwrap(),
        occurred_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
        token_budget: TrustedTokenUsage::from_disjoint(5_000, 8_192, 145_000, 0, 0),
        worst_case: TrustedTokenUsage::from_disjoint(150_000, 32_000, 0, 0, 0),
    };
    let rate = RateSnapshot {
        version: RateVersion::new(),
        model: request.model.clone(),
        effective_at: request.occurred_at,
        tokens: TokenRates {
            input: 2_000_000,
            output: 10_000_000,
            cache_read: 100_000,
            cache_write: 2_500_000,
            reasoning: 10_000_000,
        },
    };
    assert_eq!(
        rate.tokens.ceiling(request.token_budget).unwrap().units(),
        108_920_000_000
    );
    let journal = PgFinancialUsageRepo::new(pool.clone());
    journal
        .publish(RatePublication {
            snapshot: rate.clone(),
            provider_tokens: rate.tokens,
            supplier_fee_bps: 0,
            valid_until: rate.effective_at + chrono::Duration::days(1),
            source: "test-only-rate".to_owned(),
            verified_at: rate.effective_at,
            cache_write_policy: CacheWritePolicy::NotApplicable,
            counter_semantics: CounterSemantics::Disjoint,
        })
        .await
        .unwrap();
    journal
        .prepare(request.clone(), rate.clone())
        .await
        .unwrap();
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/reserve"))
        .and(wiremock::matchers::body_partial_json(
            serde_json::json!({ "maxProviderCostMicros": "108920" }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "organizationId": organization_id,
            "reservationId": reservation_id,
            "amountMinor": 24,
            "replayed": false,
        })))
        .expect(1)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/arm"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"armed": true})))
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/trim"))
        .and(wiremock::matchers::body_partial_json(
            serde_json::json!({ "attempt": { "providerCostMicros": "695000" } }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "amountMinor": "153", "trimmed": false, "raised": true,
        })))
        .expect(1)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/settle"))
        .and(wiremock::matchers::body_partial_json(
            serde_json::json!({ "message": { "providerCostMicros": "695000" } }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "chargedMinor": "153", "replayed": false,
        })))
        .expect(1)
        .mount(&platform)
        .await;
    let funding = PgPlatformFunding::new(
        pool.clone(),
        Arc::new(AuthServiceClient::new(
            "test-key".to_owned(),
            platform.uri(),
        )),
    );
    let authorization = funding
        .authorize(request.clone(), rate.clone())
        .await
        .unwrap();
    let admission = AuthorizedInvocation {
        request: request.clone(),
        rate,
        funding: authorization,
    };
    journal.admit(admission.clone()).await.unwrap();
    let record = InvocationRecord {
        state: InvocationState::Unresolved {
            evidence: FinalizeInvocation {
                invocation_id: request.invocation_id,
                occurred_at: request.occurred_at,
                provider_request_id: None,
                outcome: ProviderOutcome::Cancelled,
                usage: UsageEvidence::Missing(UnresolvedReason::UsageNotReported),
            },
        },
        admission,
    };
    journal.finish(record.clone()).await.unwrap();
    funding.finalize(record).await.unwrap();
    assert!(funding.close_run(request.run_id).await.unwrap());
    assert_eq!(
        funding.settle_closed_run(request.run_id).await.unwrap(),
        Some(153)
    );
    platform.verify().await;
}
