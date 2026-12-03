use super::*;
use crate::domain::{
    AiFeature, CompletionUsage, ModelPricing, Price, SYSTEM_USER_ID, Usage, UsageAmount,
    UsageApiParams, UsageRepo,
};
use crate::outbound::PgUsageRepo;
use chrono::Duration;
use macro_db_migrator::MACRO_DB_MIGRATIONS;

fn publication() -> RatePublication {
    let effective_at = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
    RatePublication {
        provider_tokens: TokenRates {
            input: 1_000_000,
            output: 2_000_000,
            cache_read: 100_000,
            cache_write: 1_250_000,
            reasoning: 2_000_000,
        },
        supplier_fee_bps: 0,
        snapshot: RateSnapshot {
            version: RateVersion::new(),
            model: ProviderModel::new("test-provider", "test-model").unwrap(),
            effective_at,
            tokens: TokenRates {
                input: 1_000_000,
                output: 2_000_000,
                cache_read: 100_000,
                cache_write: 1_250_000,
                reasoning: 2_000_000,
            },
        },
        valid_until: effective_at + Duration::days(30),
        source: "https://example.com/public-prices".into(),
        verified_at: effective_at,
        cache_write_policy: CacheWritePolicy::FiveMinutes,
        counter_semantics: CounterSemantics::InclusiveTotals,
    }
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn supplier_fee_provenance_round_trips_with_the_loaded_rate(pool: PgPool) {
    let repo = PgFinancialUsageRepo::new(pool);
    let mut rate = publication();
    rate.supplier_fee_bps = 550;
    rate.snapshot.tokens = rate.provider_tokens.with_supplier_fee(550).unwrap();
    repo.publish(rate.clone()).await.unwrap();
    assert_eq!(
        repo.publication(rate.snapshot.version).await.unwrap(),
        Some(rate.clone())
    );
    assert_eq!(
        repo.resolve(rate.snapshot.model.clone(), rate.snapshot.effective_at)
            .await
            .unwrap(),
        rate.snapshot
    );
}

fn request(rate: &RateSnapshot) -> BeginInvocation {
    BeginInvocation {
        run_id: RunId::new(),
        invocation_id: InvocationId::new(),
        user: SYSTEM_USER_ID.clone(),
        feature: AiFeature::Chat,
        entity: None,
        model: rate.model.clone(),
        // Preserve exact nanoseconds through evidence replay despite timestamptz precision.
        occurred_at: rate.effective_at + Duration::nanoseconds(123_456_789),
        token_budget: TrustedTokenUsage::from_disjoint(100, 50, 40, 30, 20),
        worst_case: TrustedTokenUsage::from_disjoint(100, 50, 40, 30, 20),
    }
}

fn admission(request: BeginInvocation, rate: RateSnapshot) -> AuthorizedInvocation {
    let funding = FundingAuthorization {
        id: FundingAuthorizationId::new(),
        invocation_id: request.invocation_id,
        maximum_public_usage: rate.tokens.ceiling(request.token_budget).unwrap(),
    };
    AuthorizedInvocation {
        request,
        rate,
        funding,
    }
}

fn record(admission: AuthorizedInvocation) -> InvocationRecord {
    let usage = TrustedTokenUsage::from_inclusive_totals(100, 50, 40, 30, 20).unwrap();
    let evidence = FinalizeInvocation {
        invocation_id: admission.request.invocation_id,
        occurred_at: admission.request.occurred_at + Duration::seconds(1),
        provider_request_id: Some(ProviderRequestId::new("provider-request-id").unwrap()),
        outcome: ProviderOutcome::Cancelled,
        usage: UsageEvidence::Reported(usage),
    };
    let public_usage = admission.rate.tokens.price(usage).unwrap();
    InvocationRecord {
        admission,
        state: InvocationState::Priced {
            evidence,
            public_usage,
        },
    }
}

fn scan() -> PendingInvocations {
    PendingInvocations {
        after: None,
        before: publication().valid_until,
        limit: 100.try_into().unwrap(),
    }
}

async fn prepare(repo: &PgFinancialUsageRepo) -> AuthorizedInvocation {
    let publication = publication();
    repo.publish(publication.clone()).await.unwrap();
    let request = request(&publication.snapshot);
    repo.prepare(request.clone(), publication.snapshot.clone())
        .await
        .unwrap();
    admission(request, publication.snapshot)
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn closed_run_rejects_late_admission_but_replays_existing_facts(pool: PgPool) {
    let repo = PgFinancialUsageRepo::new(pool.clone());
    let first = prepare(&repo).await;
    assert_eq!(
        repo.admit(first.clone()).await.unwrap().disposition,
        WriteDisposition::Inserted
    );
    sqlx::query("INSERT INTO ai_platform_run_completion (run_id) VALUES ($1)")
        .bind(first.request.run_id.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        repo.admit(first.clone()).await.unwrap().disposition,
        WriteDisposition::Replayed
    );
    let mut late_request = first.request.clone();
    late_request.invocation_id = InvocationId::new();
    repo.prepare(late_request.clone(), first.rate.clone())
        .await
        .unwrap();
    assert!(matches!(
        repo.admit(admission(late_request, first.rate)).await,
        Err(FinancialError::FundingDenied)
    ));
    assert!(repo.pending_admissions(scan()).await.unwrap().is_empty());
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn rate_publications_are_immutable_qualified_and_expire_closed(pool: PgPool) {
    let repo = PgFinancialUsageRepo::new(pool.clone());
    let original = publication();
    assert_eq!(
        repo.publish(original.clone()).await.unwrap(),
        WriteDisposition::Inserted
    );
    assert_eq!(
        repo.publish(original.clone()).await.unwrap(),
        WriteDisposition::Replayed
    );
    let mut changed = original.clone();
    changed.snapshot.tokens.input += 1;
    changed.provider_tokens.input += 1;
    assert!(repo.publish(changed).await.is_err());
    assert_eq!(
        repo.publication(original.snapshot.version).await.unwrap(),
        Some(original.clone())
    );
    assert!(matches!(
        repo.resolve(
            ProviderModel::new("other", "test-model").unwrap(),
            original.snapshot.effective_at
        )
        .await,
        Err(FinancialError::RateUnavailable)
    ));
    let mut other_provider = original.clone();
    other_provider.snapshot.version = RateVersion::new();
    other_provider.snapshot.model = ProviderModel::new("other", "test-model").unwrap();
    other_provider.snapshot.tokens.input += 10;
    other_provider.provider_tokens.input += 10;
    repo.publish(other_provider.clone()).await.unwrap();
    assert_eq!(
        repo.resolve(
            other_provider.snapshot.model.clone(),
            original.snapshot.effective_at
        )
        .await
        .unwrap(),
        other_provider.snapshot
    );
    assert!(
        repo.resolve(
            original.snapshot.model.clone(),
            original.snapshot.effective_at - Duration::microseconds(1)
        )
        .await
        .is_err()
    );
    let mut replacement = original.clone();
    replacement.snapshot.version = RateVersion::new();
    replacement.snapshot.effective_at += Duration::days(1);
    replacement.valid_until = replacement.snapshot.effective_at + Duration::days(1);
    repo.publish(replacement.clone()).await.unwrap();
    assert_eq!(
        repo.resolve(
            original.snapshot.model.clone(),
            replacement.snapshot.effective_at
        )
        .await
        .unwrap(),
        replacement.snapshot
    );
    assert!(matches!(
        repo.resolve(original.snapshot.model.clone(), replacement.valid_until)
            .await,
        Err(FinancialError::RateUnavailable)
    ));
    // A different UUID cannot introduce an ambiguous version for the same effective time.
    let mut collision = original.clone();
    collision.snapshot.version = RateVersion::new();
    assert!(repo.publish(collision).await.is_err());
    assert!(
        sqlx::query!(
            "UPDATE ai_financial_rate SET model = 'mutated' WHERE version = $1",
            original.snapshot.version.as_uuid()
        )
        .execute(&pool)
        .await
        .is_err()
    );
    assert!(
        sqlx::query!(
            "DELETE FROM ai_financial_rate WHERE version = $1",
            original.snapshot.version.as_uuid()
        )
        .execute(&pool)
        .await
        .is_err()
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn lost_acknowledgements_and_concurrent_replays_write_once(pool: PgPool) {
    let repo = PgFinancialUsageRepo::new(pool);
    let admission = prepare(&repo).await;
    let id = admission.request.invocation_id;
    assert!(repo.get(id).await.unwrap().is_none());
    assert_eq!(repo.pending_admissions(scan()).await.unwrap().len(), 1);
    let (left, right) = tokio::join!(repo.admit(admission.clone()), repo.admit(admission.clone()));
    let results = [left.unwrap(), right.unwrap()];
    assert_eq!(
        results
            .iter()
            .filter(|result| result.disposition == WriteDisposition::Inserted)
            .count(),
        1
    );
    assert_eq!(
        repo.admit(admission.clone()).await.unwrap().disposition,
        WriteDisposition::Replayed
    );
    assert!(repo.pending_admissions(scan()).await.unwrap().is_empty());
    assert_eq!(
        repo.pending(scan()).await.unwrap()[0].state,
        InvocationState::Pending
    );
    let record = record(admission);
    let (left, right) = tokio::join!(repo.finish(record.clone()), repo.finish(record.clone()));
    let results = [left.unwrap(), right.unwrap()];
    assert_eq!(
        results
            .iter()
            .filter(|result| result.disposition == WriteDisposition::Inserted)
            .count(),
        1
    );
    // Crash after evidence commit is still discoverable for funding handoff.
    assert_eq!(repo.pending(scan()).await.unwrap(), vec![record.clone()]);
    assert_eq!(repo.get(id).await.unwrap(), Some(record.clone()));
    repo.acknowledge_funding(id).await.unwrap();
    repo.acknowledge_funding(id).await.unwrap();
    assert!(repo.pending(scan()).await.unwrap().is_empty());
    assert_eq!(
        repo.finish(record).await.unwrap().disposition,
        WriteDisposition::Replayed
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn conflicting_replays_and_direct_mutation_cannot_replace_facts(pool: PgPool) {
    let repo = PgFinancialUsageRepo::new(pool.clone());
    let admission = prepare(&repo).await;
    repo.admit(admission.clone()).await.unwrap();
    let mut changed = admission.request.clone();
    changed.user = MacroUserIdStr::try_from("macro|other@example.com".to_owned()).unwrap();
    assert!(matches!(
        repo.prepare(changed, admission.rate.clone()).await,
        Err(FinancialError::ReplayConflict {
            phase: ReplayPhase::Begin,
            ..
        })
    ));
    let mut changed_funding = admission.clone();
    changed_funding.funding.id = FundingAuthorizationId::new();
    assert!(matches!(
        repo.admit(changed_funding).await,
        Err(FinancialError::ReplayConflict {
            phase: ReplayPhase::Begin,
            ..
        })
    ));
    let original = record(admission.clone());
    repo.finish(original.clone()).await.unwrap();
    let mut changed = original.clone();
    if let InvocationState::Priced { evidence, .. } = &mut changed.state {
        evidence.outcome = ProviderOutcome::Succeeded;
    }
    assert!(matches!(
        repo.finish(changed).await,
        Err(FinancialError::ReplayConflict {
            phase: ReplayPhase::Finalize,
            ..
        })
    ));
    let mut mispriced = original.clone();
    if let InvocationState::Priced { public_usage, .. } = &mut mispriced.state {
        *public_usage = PublicUsage::from_units(0);
    }
    assert!(matches!(
        repo.finish(mispriced).await,
        Err(FinancialError::InvalidTokenUsage)
    ));
    assert!(sqlx::query!("UPDATE ai_financial_invocation SET finalization = NULL, finalized_at = NULL WHERE invocation_id = $1", admission.request.invocation_id.as_uuid()).execute(&pool).await.is_err());
    assert!(
        sqlx::query!(
            "UPDATE ai_financial_invocation SET request = '{}'::jsonb WHERE invocation_id = $1",
            admission.request.invocation_id.as_uuid()
        )
        .execute(&pool)
        .await
        .is_err()
    );
    assert_eq!(
        repo.get(admission.request.invocation_id).await.unwrap(),
        Some(original)
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn interrupted_and_unpriced_invocations_remain_recoverable_with_bounded_scans(pool: PgPool) {
    let repo = PgFinancialUsageRepo::new(pool);
    let first = prepare(&repo).await;
    repo.admit(first.clone()).await.unwrap();
    let mut second_request = first.request.clone();
    second_request.invocation_id = InvocationId::new();
    repo.prepare(second_request.clone(), first.rate.clone())
        .await
        .unwrap();
    let second = admission(second_request, first.rate.clone());
    repo.admit(second.clone()).await.unwrap();
    let missing = InvocationRecord {
        admission: first.clone(),
        state: InvocationState::Unresolved {
            evidence: FinalizeInvocation {
                invocation_id: first.request.invocation_id,
                occurred_at: first.request.occurred_at,
                provider_request_id: None,
                outcome: ProviderOutcome::Unknown,
                usage: UsageEvidence::Missing(UnresolvedReason::Interrupted),
            },
        },
    };
    repo.finish(missing.clone()).await.unwrap();
    repo.acknowledge_funding(first.request.invocation_id)
        .await
        .unwrap();
    let overflow = InvocationRecord {
        admission: second.clone(),
        state: InvocationState::Unpriced {
            evidence: FinalizeInvocation {
                invocation_id: second.request.invocation_id,
                occurred_at: second.request.occurred_at,
                provider_request_id: None,
                outcome: ProviderOutcome::Failed,
                usage: UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(
                    u64::MAX,
                    0,
                    0,
                    0,
                    0,
                )),
            },
            reason: UnpricedReason::ArithmeticOverflow,
        },
    };
    repo.finish(overflow.clone()).await.unwrap();
    repo.acknowledge_funding(second.request.invocation_id)
        .await
        .unwrap();
    assert_eq!(
        repo.get(second.request.invocation_id).await.unwrap(),
        Some(overflow)
    );
    assert_eq!(repo.pending(scan()).await.unwrap().len(), 2);
    let mut query = scan();
    query.limit = 1.try_into().unwrap();
    let page = repo.pending(query).await.unwrap();
    assert_eq!(page.len(), 1);
    query.after = Some(page[0].admission.request.invocation_id);
    assert_eq!(repo.pending(query).await.unwrap().len(), 1);
    query.before = first.rate.effective_at;
    assert!(repo.pending(query).await.unwrap().is_empty());
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn legacy_analytics_writes_and_repricing_leave_financial_evidence_unchanged(pool: PgPool) {
    let repo = PgFinancialUsageRepo::new(pool.clone());
    let admission = prepare(&repo).await;
    repo.admit(admission.clone()).await.unwrap();
    let original = record(admission.clone());
    repo.finish(original.clone()).await.unwrap();
    let analytics = PgUsageRepo::new(pool);
    let pricing = ModelPricing::Tokens {
        input: 1.0,
        output: 2.0,
        cache_read: None,
        cache_write: None,
    };
    let amount = UsageAmount::Tokens {
        input: 1_000_000,
        output: 0,
        cache_read: 0,
        cache_write: 0,
    };
    analytics
        .insert_usage(
            &CompletionUsage {
                feature: AiFeature::Chat,
                user: SYSTEM_USER_ID.clone(),
                entity: None,
                agent_api_key_id: None,
                request: None,
                agent_session_id: None,
                cost: Usage {
                    amount,
                    model: "test-model".into(),
                    price: Price::compute(pricing, amount),
                    created_at: Utc::now(),
                },
            },
            false,
        )
        .await
        .unwrap();
    analytics
        .set_pricing(
            "test-model",
            ModelPricing::Tokens {
                input: 99.0,
                output: 99.0,
                cache_read: None,
                cache_write: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        analytics
            .query_usage(&UsageApiParams::default())
            .await
            .unwrap()[0]
            .cost
            .price
            .unwrap()
            .total,
        99.0
    );
    assert_eq!(
        repo.get(admission.request.invocation_id).await.unwrap(),
        Some(original)
    );
    assert_eq!(
        repo.resolve(admission.rate.model.clone(), admission.request.occurred_at)
            .await
            .unwrap(),
        admission.rate
    );
}

/// A reviewed rate file (`testdata/rates`, a copy of a published rate), as `ai-billing publish-rate` reads it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewedRateFile {
    version: Uuid,
    provider: String,
    model: String,
    effective_at: DateTime<Utc>,
    valid_until: DateTime<Utc>,
    source: String,
    verified_at: DateTime<Utc>,
    supplier_fee_bps: u16,
    provider_tokens: ReviewedTokens,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewedTokens {
    input_pico_usd_per_token: u64,
    output_pico_usd_per_token: u64,
    cache_read_pico_usd_per_token: u64,
    cache_write_pico_usd_per_token: u64,
    reasoning_pico_usd_per_token: u64,
}

/// The publication `publish-rate` builds from `file` (every lineup file is
/// provider default cache writes with disjoint counters).
fn reviewed_publication(file: &str) -> RatePublication {
    let file: ReviewedRateFile = serde_json::from_str(file).unwrap();
    let provider_tokens = TokenRates {
        input: file.provider_tokens.input_pico_usd_per_token,
        output: file.provider_tokens.output_pico_usd_per_token,
        cache_read: file.provider_tokens.cache_read_pico_usd_per_token,
        cache_write: file.provider_tokens.cache_write_pico_usd_per_token,
        reasoning: file.provider_tokens.reasoning_pico_usd_per_token,
    };
    RatePublication {
        snapshot: RateSnapshot {
            version: RateVersion::try_from(file.version).unwrap(),
            model: ProviderModel::new(file.provider, file.model).unwrap(),
            effective_at: file.effective_at,
            tokens: provider_tokens
                .with_supplier_fee(file.supplier_fee_bps)
                .unwrap(),
        },
        provider_tokens,
        supplier_fee_bps: file.supplier_fee_bps,
        valid_until: file.valid_until,
        source: file.source,
        verified_at: file.verified_at,
        cache_write_policy: CacheWritePolicy::ProviderDefault,
        counter_semantics: CounterSemantics::Disjoint,
    }
}

/// The rates migration 20261119224700 publishes for the non-Claude lineup
/// decode to exactly what `publish-rate` writes from the reviewed files, so a
/// later operator publish of the same file replays instead of conflicting.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn migrated_lineup_rates_decode_as_their_reviewed_files(pool: PgPool) {
    let repo = PgFinancialUsageRepo::new(pool);
    let files = [
        include_str!(
            "../../../testdata/rates/vercel-deepseek-deepseek-v4-1-flash-1017.json"
        ),
        include_str!(
            "../../../testdata/rates/vercel-deepseek-deepseek-v4-pro-0813.json"
        ),
        include_str!("../../../testdata/rates/vercel-zai-glm-5-3.json"),
        include_str!("../../../testdata/rates/vercel-minimax-minimax-m3.json"),
        include_str!("../../../testdata/rates/vercel-mistral-mistral-large-4.json"),
    ];
    for file in files {
        let reviewed = reviewed_publication(file);
        let model = reviewed.snapshot.model.model().to_owned();
        assert_eq!(
            repo.publication(reviewed.snapshot.version).await.unwrap(),
            Some(reviewed.clone()),
            "{model}"
        );
        assert_eq!(
            repo.publish(reviewed.clone()).await.unwrap(),
            WriteDisposition::Replayed,
            "{model}"
        );
        assert_eq!(
            repo.resolve(reviewed.snapshot.model.clone(), reviewed.snapshot.effective_at)
                .await
                .unwrap(),
            reviewed.snapshot,
            "{model}"
        );
    }
}

/// Every model the gateway catalog allows outside Claude has a current
/// financial rate priced as its catalog row. A model allowed without one fails
/// every funded call with "immutable financial rate unavailable". Claude rows
/// are published by the operator outside migrations, so they are not checked.
/// This fails when a rate expires too: production would fail the same way.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn every_allowed_non_claude_gateway_model_has_a_current_catalog_rate(pool: PgPool) {
    let repo = PgFinancialUsageRepo::new(pool.clone());
    let rows = sqlx::query!(
        r#"SELECT gateway AS "gateway!", model_id AS "model_id!", fee_bps AS "fee_bps!",
                  (prompt_usd_per_mtok * 1000000)::bigint AS "input!",
                  (completion_usd_per_mtok * 1000000)::bigint AS "output!",
                  (cache_read_usd_per_mtok * 1000000)::bigint AS "cache_read!",
                  (cache_write_usd_per_mtok * 1000000)::bigint AS "cache_write!"
           FROM ai_gateway_catalog
           WHERE allowed AND model_id NOT LIKE 'anthropic/%'
           ORDER BY model_id"#,
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let allowed: Vec<&str> = rows.iter().map(|row| row.model_id.as_str()).collect();
    for model in [
        "deepseek/deepseek-v4.1-flash-1017",
        "deepseek/deepseek-v4-pro-0813",
        "zai/glm-5.3",
        "minimax/minimax-m3",
        "mistral/mistral-large-4",
        "google/gemini-3.8-flash",
    ] {
        assert!(allowed.contains(&model), "{model} is not allowed");
    }
    assert_eq!(allowed.len(), 6, "{allowed:?}");
    let now = Utc::now();
    for row in &rows {
        let model = ProviderModel::new(row.gateway.clone(), row.model_id.clone()).unwrap();
        let snapshot = repo
            .resolve(model.clone(), now)
            .await
            .unwrap_or_else(|error| panic!("{} has no current rate: {error:?}", row.model_id));
        let base = TokenRates {
            input: u64::try_from(row.input).unwrap(),
            output: u64::try_from(row.output).unwrap(),
            cache_read: u64::try_from(row.cache_read).unwrap(),
            cache_write: u64::try_from(row.cache_write).unwrap(),
            reasoning: u64::try_from(row.output).unwrap(),
        };
        let fee = u16::try_from(row.fee_bps).unwrap();
        assert_eq!(
            snapshot.tokens,
            base.with_supplier_fee(fee).unwrap(),
            "{}",
            row.model_id
        );
        let publication = repo.publication(snapshot.version).await.unwrap().unwrap();
        assert_eq!(publication.provider_tokens, base, "{}", row.model_id);
        assert_eq!(publication.supplier_fee_bps, fee, "{}", row.model_id);
    }
}

/// A catalog model with no published rate (GLM 5.3 Flash, not allowed) is
/// refused: the failure the lineup guard and the test above catch before an
/// allowed model reaches production without a rate.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_catalog_model_without_a_rate_is_unavailable(pool: PgPool) {
    let repo = PgFinancialUsageRepo::new(pool);
    assert!(matches!(
        repo.resolve(
            ProviderModel::new("vercel", "zai/glm-5.3-flash").unwrap(),
            Utc::now()
        )
        .await,
        Err(FinancialError::RateUnavailable)
    ));
}
