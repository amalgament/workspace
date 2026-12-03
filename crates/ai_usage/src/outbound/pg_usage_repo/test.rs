use super::*;
use crate::domain::service::UsageServiceImpl;
use crate::domain::{
    AiFeature, CompletionUsage, SYSTEM_USER_ID, Usage, UsageApiParams, UsageContext,
};
use chrono::Utc;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;

fn completion(feature: AiFeature, model: &str, input: u64, output: u64) -> CompletionUsage {
    CompletionUsage {
        feature,
        user: SYSTEM_USER_ID.clone(),
        entity: None,
        agent_api_key_id: None,
        request: None,
        agent_session_id: None,
        cost: Usage {
            amount: UsageAmount::Tokens {
                input,
                output,
                cache_read: 0,
                cache_write: 0,
            },
            model: model.to_string(),
            price: None,
            created_at: Utc::now(),
        },
    }
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn seeded_pricing_is_available(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);
    let price = repo.get_pricing("claude-opus-4-8").await.unwrap();
    assert_eq!(
        price,
        Some(ModelPricing::Tokens {
            input: 5.0,
            output: 25.0,
            cache_read: Some(0.5),
            cache_write: Some(6.25),
        })
    );
    let price = repo.get_pricing("claude-opus-5").await.unwrap();
    assert_eq!(
        price,
        Some(ModelPricing::Tokens {
            input: 5.0,
            output: 25.0,
            cache_read: Some(0.5),
            cache_write: Some(6.25),
        })
    );
    let price = repo.get_pricing("claude-opus-5-5").await.unwrap();
    assert_eq!(
        price,
        Some(ModelPricing::Tokens {
            input: 4.0,
            output: 20.0,
            cache_read: Some(0.2),
            cache_write: Some(5.0),
        })
    );
    assert_eq!(
        repo.get_pricing("whisper-1").await.unwrap(),
        Some(ModelPricing::Audio { per_minute: 0.006 })
    );
    assert_eq!(
        repo.get_pricing("tavily").await.unwrap(),
        Some(ModelPricing::ProviderCredits { per_credit: 0.008 })
    );
    let price = repo
        .get_pricing("gemini-2.5-flash-image")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        price,
        ModelPricing::Tokens {
            input: 0.30,
            output: 30.0,
            cache_read: None,
            cache_write: None,
        }
    );
    let cost = crate::Price::compute(
        price,
        UsageAmount::Tokens {
            input: 100,
            output: 1290,
            cache_read: 0,
            cache_write: 0,
        },
    )
    .unwrap();
    assert!((cost.total - 0.03873).abs() < 0.000001);
    assert_eq!(repo.get_pricing("nonexistent-model").await.unwrap(), None);
}

/// Usage on an agent's own key references that key, and forgetting the key
/// keeps the usage while dropping the reference.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn usage_references_the_agent_key_that_paid_for_it(pool: PgPool) {
    let key_id = sqlx::query_scalar!(
        r#"
        WITH owner_identity AS (
            INSERT INTO macro_user (id, username, email, stripe_customer_id)
            VALUES (gen_random_uuid(), 'owner@example.com', 'owner@example.com', 'stripe_owner')
            RETURNING id
        ), owner_profile AS (
            INSERT INTO "User" ("id", "email", "macro_user_id")
            SELECT 'macro|owner@example.com', 'owner@example.com', id FROM owner_identity
            RETURNING "id"
        ), agent AS (
            INSERT INTO bots (id, kind, name, handle, has_agent, owner_user_id)
            SELECT gen_random_uuid(), 'owned', 'Agent', 'agent', true, "id" FROM owner_profile
            RETURNING id
        )
        INSERT INTO agent_api_keys (
            bot_id, provider, key_ciphertext, encryption_version, kms_key_id, key_prefix
        )
        SELECT id, 'anthropic', '\x01'::bytea, 1, 'kms-key', 'sk-ant-' FROM agent
        RETURNING bot_id
        "#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let repo = PgUsageRepo::new(pool.clone());
    let mut row = completion(AiFeature::AgentSession, "claude-opus-5", 10, 20);
    row.agent_api_key_id = Some(key_id);
    repo.insert_usage(&row, false).await.unwrap();

    let rows = repo.query_usage(&UsageApiParams::default()).await.unwrap();
    assert_eq!(rows[0].agent_api_key_id, Some(key_id));

    sqlx::query!("DELETE FROM agent_api_keys WHERE bot_id = $1", key_id)
        .execute(&pool)
        .await
        .unwrap();
    let rows = repo.query_usage(&UsageApiParams::default()).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].agent_api_key_id, None);
}

/// What an agent session's turns and titles spend is recorded against the
/// session, so it sums per session; usage outside any session names none.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn agent_session_usage_rows_carry_their_session(pool: PgPool) {
    let service = UsageServiceImpl::new(PgUsageRepo::new(pool.clone()));
    let owner = MacroUserIdStr::try_from("macro|owner@example.com".to_owned()).unwrap();
    let session = macro_uuid::generate_uuid_v7();
    let other_session = macro_uuid::generate_uuid_v7();
    let one_million_input = UsageAmount::Tokens {
        input: 1_000_000,
        output: 0,
        cache_read: 0,
        cache_write: 0,
    };
    for context in [
        UsageContext::new(AiFeature::NonBillableAgentSession, owner.clone())
            .with_agent_session(Some(session)),
        UsageContext::new(AiFeature::ChatRename, owner.clone())
            .with_entity(Some(session))
            .with_agent_session(Some(session)),
        UsageContext::new(AiFeature::AgentSession, owner.clone())
            .with_agent_session(Some(other_session)),
        UsageContext::new(AiFeature::Chat, owner.clone()),
    ] {
        service
            .record_now(context.into_event("claude-opus-5".into(), one_million_input))
            .await
            .unwrap();
    }

    let session_total = sqlx::query_scalar!(
        r#"SELECT SUM(total) AS "total!" FROM ai_usage WHERE agent_session_id = $1"#,
        session,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!((session_total - 10.0).abs() < 1e-3);

    let mut rows: Vec<_> = PgUsageRepo::new(pool)
        .query_usage(&UsageApiParams::default())
        .await
        .unwrap()
        .into_iter()
        .map(|row| (row.feature, row.agent_session_id))
        .collect();
    rows.sort();
    assert_eq!(
        rows,
        vec![
            (AiFeature::Chat, None),
            (AiFeature::ChatRename, Some(session)),
            (AiFeature::AgentSession, Some(other_session)),
            (AiFeature::NonBillableAgentSession, Some(session)),
        ]
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn insert_and_query_roundtrips(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);

    let mut row = completion(AiFeature::Chat, "claude-opus-4-8", 1_000_000, 1_000_000);
    row.cost.price = Price::compute(
        repo.get_pricing("claude-opus-4-8").await.unwrap().unwrap(),
        row.cost.amount,
    );
    repo.insert_usage(&row, true).await.unwrap();
    repo.insert_usage(
        &completion(AiFeature::Memory, "unknown-model", 10, 20),
        false,
    )
    .await
    .unwrap();

    let all = repo.query_usage(&UsageApiParams::default()).await.unwrap();
    assert_eq!(all.len(), 2);

    let chat_only = repo
        .query_usage(&UsageApiParams {
            features: vec![AiFeature::Chat],
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(chat_only.len(), 1);
    let priced = &chat_only[0];
    assert_eq!(priced.feature, AiFeature::Chat);
    assert!((priced.cost.price.as_ref().unwrap().total - 30.0).abs() < 1e-3);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn gemini_3_8_flash_is_priced_like_deepseek_v4p1_flash(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);

    assert_eq!(
        repo.get_pricing("google/gemini-3.8-flash").await.unwrap(),
        Some(ModelPricing::Tokens {
            input: 0.3,
            output: 1.2,
            cache_read: Some(0.03),
            cache_write: None,
        })
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn set_pricing_recomputes_existing_rows_at_the_discounted_rate(pool: PgPool) {
    let repo = PgUsageRepo::new(pool.clone());
    repo.set_pricing(
        "discounted-model",
        ModelPricing::Tokens {
            input: 2.0,
            output: 8.0,
            cache_read: None,
            cache_write: None,
        },
    )
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO ai_pricing_discount (model, input_discount_percent, output_discount_percent) VALUES ('discounted-model', 25, 50)"
    )
    .execute(&pool)
    .await
    .unwrap();
    repo.insert_usage(
        &completion(
            AiFeature::Automation,
            "discounted-model",
            1_000_000,
            1_000_000,
        ),
        true,
    )
    .await
    .unwrap();

    repo.set_pricing(
        "discounted-model",
        ModelPricing::Tokens {
            input: 4.0,
            output: 8.0,
            cache_read: None,
            cache_write: None,
        },
    )
    .await
    .unwrap();

    let after = repo.query_usage(&UsageApiParams::default()).await.unwrap();
    let price = after[0].cost.price.as_ref().unwrap();
    // 1M input * $4/1M * 75% + 1M output * $8/1M * 50% = $3 + $4
    assert!((price.total - 7.0).abs() < 1e-3);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn set_pricing_recomputes_existing_rows(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);

    // Record with an unknown model so price starts NULL.
    repo.insert_usage(
        &completion(AiFeature::Automation, "brand-new-model", 1_000_000, 0),
        true,
    )
    .await
    .unwrap();

    let before = repo.query_usage(&UsageApiParams::default()).await.unwrap();
    assert!(before[0].cost.price.is_none());

    repo.set_pricing(
        "brand-new-model",
        ModelPricing::Tokens {
            input: 2.0,
            output: 8.0,
            cache_read: None,
            cache_write: None,
        },
    )
    .await
    .unwrap();

    let after = repo.query_usage(&UsageApiParams::default()).await.unwrap();
    let price = after[0].cost.price.as_ref().unwrap();
    assert!((price.total - 2.0).abs() < 1e-3); // 1M input * $2/1M = $2
    assert_eq!(
        repo.get_pricing("brand-new-model").await.unwrap(),
        Some(ModelPricing::Tokens {
            input: 2.0,
            output: 8.0,
            cache_read: None,
            cache_write: None,
        })
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn counting_decisions_survive_repricing_and_remain_visible_to_analytics(pool: PgPool) {
    let repo = PgUsageRepo::new(pool.clone());
    let model = "counting-test-model";
    let row = completion(AiFeature::Chat, model, 1_000_000, 0);
    repo.insert_usage(&row, true).await.unwrap();
    repo.insert_usage(&row, false).await.unwrap();
    // Legacy writers omit the column, just like historical rows before migration.
    sqlx::query!(
        r#"INSERT INTO ai_usage (id, feature, user_id, model, input_tokens, output_tokens)
           VALUES ($1, 'chat', $2, $3, 1000000, 0)"#,
        macro_uuid::generate_uuid_v7(),
        row.user.as_ref(),
        model,
    )
    .execute(&pool)
    .await
    .unwrap();

    let before = sqlx::query!("SELECT id, count_usage FROM ai_usage ORDER BY id")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(before.iter().filter(|row| row.count_usage).count(), 1);
    assert_eq!(before.len(), 3);

    for pricing in [
        ModelPricing::Tokens {
            input: 2.0,
            output: 8.0,
            cache_read: None,
            cache_write: None,
        },
        ModelPricing::Audio { per_minute: 0.006 },
        ModelPricing::Tokens {
            input: 4.0,
            output: 16.0,
            cache_read: None,
            cache_write: None,
        },
    ] {
        repo.set_pricing(model, pricing).await.unwrap();
        let after = sqlx::query!("SELECT id, count_usage FROM ai_usage ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert!(before.iter().zip(&after).all(
            |(before, after)| before.id == after.id && before.count_usage == after.count_usage
        ));
        let all = repo.query_usage(&UsageApiParams::default()).await.unwrap();
        assert_eq!(
            all.len(),
            3,
            "admin analytics includes uncounted and legacy rows"
        );
        let expected = Price::compute(pricing, row.cost.amount);
        assert!(all.iter().all(|row| row.cost.price == expected));
    }
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn query_filters_by_user(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);

    let mut other = completion(AiFeature::Chat, "claude-opus-4-8", 1, 1);
    other.user = MacroUserIdStr::try_from("macro|someone@example.com".to_string()).unwrap();
    repo.insert_usage(&other, true).await.unwrap();
    repo.insert_usage(&completion(AiFeature::Chat, "claude-opus-4-8", 1, 1), false)
        .await
        .unwrap();

    let only_other = repo
        .query_usage(&UsageApiParams {
            include_users: vec![
                MacroUserIdStr::try_from("macro|someone@example.com".to_string()).unwrap(),
            ],
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(only_other.len(), 1);
    assert_eq!(only_other[0].user.as_ref(), "macro|someone@example.com");
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn pricing_resolves_provider_qualified_ids(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);
    assert_eq!(
        repo.get_pricing("anthropic/claude-opus-5").await.unwrap(),
        Some(ModelPricing::Tokens {
            input: 5.0,
            output: 25.0,
            cache_read: Some(0.5),
            cache_write: Some(6.25),
        })
    );
    assert_eq!(
        repo.get_pricing("claude-sonnet-5").await.unwrap(),
        Some(ModelPricing::Tokens {
            input: 2.0,
            output: 10.0,
            cache_read: Some(0.2),
            cache_write: Some(2.5),
        })
    );
    assert_eq!(
        repo.get_pricing("openai/gpt-6-astra").await.unwrap(),
        Some(ModelPricing::Tokens {
            input: 10.0,
            output: 50.0,
            cache_read: Some(1.0),
            cache_write: Some(12.5),
        })
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn duration_usage_roundtrips_and_reprices_without_affecting_tokens(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);
    let mut audio = completion(AiFeature::Dictation, "whisper-1", 0, 0);
    let amount = UsageAmount::Audio {
        duration: std::time::Duration::from_millis(90_500),
    };
    audio.cost.amount = amount;
    audio.cost.price = Price::compute(
        repo.get_pricing("whisper-1").await.unwrap().unwrap(),
        audio.cost.amount,
    );
    repo.insert_usage(&audio, false).await.unwrap();
    repo.insert_usage(
        &completion(AiFeature::Chat, "claude-opus-4-8", 1_000_000, 0),
        true,
    )
    .await
    .unwrap();

    let query = UsageApiParams {
        features: vec![AiFeature::Dictation],
        ..Default::default()
    };
    let rows = repo.query_usage(&query).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].cost.amount, amount);
    assert!((rows[0].cost.price.unwrap().total - 0.00905).abs() < 1e-7);

    for rate in [None, Some(0.012)] {
        repo.set_pricing(
            "whisper-1",
            match rate {
                Some(per_minute) => ModelPricing::Audio { per_minute },
                None => ModelPricing::Tokens {
                    input: 0.0,
                    output: 0.0,
                    cache_read: None,
                    cache_write: None,
                },
            },
        )
        .await
        .unwrap();
        let rows = repo.query_usage(&query).await.unwrap();
        assert_eq!(rows[0].cost.amount, amount);
        match rate {
            None => assert!(rows[0].cost.price.is_none()),
            Some(rate) => {
                let price = rows[0].cost.price.unwrap();
                assert_eq!(price.pricing, ModelPricing::Audio { per_minute: rate });
                assert!((price.total - 0.0181).abs() < 1e-7);
            }
        }
    }
    let chat = repo
        .query_usage(&UsageApiParams {
            features: vec![AiFeature::Chat],
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        chat[0].cost.amount,
        UsageAmount::Tokens {
            input: 1_000_000,
            output: 0,
            cache_read: 0,
            cache_write: 0,
        }
    );
    assert!(
        chat[0].cost.price.is_none(),
        "repricing another model must not touch chat rows"
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn repricing_cannot_apply_audio_rates_to_token_usage(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);
    repo.insert_usage(
        &completion(AiFeature::Chat, "mixed-history", 1_000_000, 0),
        true,
    )
    .await
    .unwrap();
    repo.set_pricing("mixed-history", ModelPricing::Audio { per_minute: 0.006 })
        .await
        .unwrap();
    let rows = repo.query_usage(&UsageApiParams::default()).await.unwrap();
    assert!(rows[0].cost.price.is_none());
    repo.set_pricing(
        "mixed-history",
        ModelPricing::Tokens {
            input: 2.0,
            output: 8.0,
            cache_read: None,
            cache_write: None,
        },
    )
    .await
    .unwrap();
    let rows = repo.query_usage(&UsageApiParams::default()).await.unwrap();
    assert_eq!(rows[0].cost.price.unwrap().total, 2.0);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn cached_token_usage_roundtrips_with_its_cache_rates(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);
    let amount = UsageAmount::Tokens {
        input: 2_000,
        output: 1_000,
        cache_read: 140_000,
        cache_write: 6_000,
    };
    let row = CompletionUsage {
        feature: AiFeature::AgentSession,
        user: SYSTEM_USER_ID.clone(),
        entity: None,
        agent_api_key_id: None,
        request: None,
        agent_session_id: None,
        cost: Usage {
            amount,
            model: "claude-opus-5".to_string(),
            price: Price::compute(
                repo.get_pricing("claude-opus-5").await.unwrap().unwrap(),
                amount,
            ),
            created_at: Utc::now(),
        },
    };
    repo.insert_usage(&row, true).await.unwrap();

    let rows = repo.query_usage(&UsageApiParams::default()).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].cost.amount,
        UsageAmount::Tokens {
            input: 2_000,
            output: 1_000,
            cache_read: 140_000,
            cache_write: 6_000,
        }
    );
    let price = rows[0].cost.price.unwrap();
    assert_eq!(
        price.pricing,
        ModelPricing::Tokens {
            input: 5.0,
            output: 25.0,
            cache_read: Some(0.5),
            cache_write: Some(6.25),
        }
    );
    assert!((price.total - 0.1425).abs() < 1e-6);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn repricing_bills_cache_tokens_and_unprices_them_without_a_cache_rate(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);
    repo.insert_usage(
        &CompletionUsage {
            feature: AiFeature::AgentSession,
            user: SYSTEM_USER_ID.clone(),
            entity: None,
            agent_api_key_id: None,
            request: None,
            agent_session_id: None,
            cost: Usage {
                amount: UsageAmount::Tokens {
                    input: 1_000_000,
                    output: 0,
                    cache_read: 1_000_000,
                    cache_write: 1_000_000,
                },
                model: "cache-repricing-model".to_string(),
                price: None,
                created_at: Utc::now(),
            },
        },
        true,
    )
    .await
    .unwrap();

    repo.set_pricing(
        "cache-repricing-model",
        ModelPricing::Tokens {
            input: 2.0,
            output: 8.0,
            cache_read: Some(0.2),
            cache_write: Some(2.5),
        },
    )
    .await
    .unwrap();
    let rows = repo.query_usage(&UsageApiParams::default()).await.unwrap();
    let price = rows[0].cost.price.unwrap();
    assert_eq!(
        price.pricing,
        ModelPricing::Tokens {
            input: 2.0,
            output: 8.0,
            cache_read: Some(0.2),
            cache_write: Some(2.5),
        }
    );
    assert!((price.total - 4.7).abs() < 1e-4);

    repo.set_pricing(
        "cache-repricing-model",
        ModelPricing::Tokens {
            input: 2.0,
            output: 8.0,
            cache_read: Some(0.2),
            cache_write: None,
        },
    )
    .await
    .unwrap();
    let rows = repo.query_usage(&UsageApiParams::default()).await.unwrap();
    assert!(
        rows[0].cost.price.is_none(),
        "cache writes without a write rate must stay unpriced"
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn accelerated_and_long_context_prices_remain_distinct(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);
    for (model, input, output, cache_read, cache_write) in [
        ("gpt-6.1-sol", 2.0, 10.0, 0.1, 2.5),
        ("gpt-6.1-sol:long", 4.0, 15.0, 0.2, 5.0),
        ("gpt-6.1-sol:priority", 4.0, 20.0, 0.2, 5.0),
        ("gpt-6.1-sol:priority:long", 8.0, 30.0, 0.4, 10.0),
        ("gpt-6.1-sol:ultrafast", 12.0, 60.0, 0.6, 15.0),
        ("gpt-6.1-sol:ultrafast:long", 24.0, 90.0, 1.2, 30.0),
        ("gpt-6-astra:long", 20.0, 75.0, 2.0, 25.0),
        ("gpt-6-astra:priority", 20.0, 100.0, 2.0, 25.0),
        ("gpt-6-astra:priority:long", 40.0, 150.0, 4.0, 50.0),
        ("gpt-6-astra:ultrafast", 60.0, 300.0, 6.0, 75.0),
        ("gpt-6-astra:ultrafast:long", 120.0, 450.0, 12.0, 150.0),
        ("claude-opus-5-5:fast", 8.0, 40.0, 0.4, 10.0),
    ] {
        assert_eq!(
            repo.get_pricing(model).await.unwrap(),
            Some(ModelPricing::Tokens {
                input,
                output,
                cache_read: Some(cache_read),
                cache_write: Some(cache_write),
            }),
            "{model}"
        );
    }
}

fn token_amount(input: u64, output: u64, cache_read: u64, cache_write: u64) -> UsageAmount {
    UsageAmount::Tokens {
        input,
        output,
        cache_read,
        cache_write,
    }
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn haiku_5_5_bills_a_prompt_over_100k_at_its_long_rates(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);
    let base = ModelPricing::Tokens {
        input: 0.10,
        output: 0.50,
        cache_read: Some(0.01),
        cache_write: Some(0.125),
    };
    let long = ModelPricing::Tokens {
        input: 0.50,
        output: 2.50,
        cache_read: Some(0.05),
        cache_write: Some(0.625),
    };
    let at = repo
        .get_pricing_for("claude-haiku-5-5", token_amount(1, 0, 99_999, 0))
        .await
        .unwrap();
    assert_eq!(at, Some(base));
    let over = repo
        .get_pricing_for(
            "anthropic/claude-haiku-5-5",
            token_amount(8, 1_700, 153_600, 12_200),
        )
        .await
        .unwrap();
    assert_eq!(over, Some(long));
}

async fn insert_catalog_model(pool: &PgPool, model_id: &str, fee_bps: i32) {
    sqlx::query!(
        "INSERT INTO ai_model_catalog (
            model_id, vendor, name, supports_tools,
            prompt_usd_per_mtok, completion_usd_per_mtok, cache_read_usd_per_mtok,
            long_threshold_tokens, long_prompt_usd_per_mtok, long_completion_usd_per_mtok,
            fee_bps, price_endpoints, message_cost_usd, tier
        ) VALUES ($1, 'openai', 'test', true, 2, 10, 0.2, 200000, 4, 15, $2, 3, 0.01, 'medium')",
        model_id,
        fee_bps,
    )
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn openrouter_models_price_from_the_catalog_with_its_fee(pool: PgPool) {
    insert_catalog_model(&pool, "openai/gpt-test", 550).await;
    let repo = PgUsageRepo::new(pool);
    let Some(ModelPricing::Tokens {
        input,
        output,
        cache_read,
        cache_write,
    }) = repo
        .get_pricing_for("openrouter/openai/gpt-test", token_amount(1_000, 100, 0, 0))
        .await
        .unwrap()
    else {
        panic!("catalog model unpriced");
    };
    assert!((input - 2.11).abs() < 1e-5, "{input}");
    assert!((output - 10.55).abs() < 1e-5, "{output}");
    assert!((cache_read.unwrap() - 0.211).abs() < 1e-6);
    // No published cache-write rate: billed at 1.25x input, never unpriced.
    assert!((cache_write.unwrap() - 2.6375).abs() < 1e-5);

    // Any spelling of the prefix prices from the catalog.
    for model in [
        "OpenRouter/openai/gpt-test",
        " openrouter/openai/gpt-test ",
        "openrouter/OpenAI/GPT-Test",
    ] {
        assert!(
            repo.get_pricing_for(model, token_amount(1, 1, 0, 0))
                .await
                .unwrap()
                .is_some(),
            "{model:?}"
        );
    }

    let Some(ModelPricing::Tokens { input, output, .. }) = repo
        .get_pricing_for("openrouter/openai/gpt-test", token_amount(200_001, 0, 0, 0))
        .await
        .unwrap()
    else {
        panic!("catalog model unpriced");
    };
    assert!((input - 4.22).abs() < 1e-5, "{input}");
    assert!((output - 15.825).abs() < 1e-5, "{output}");
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn openrouter_models_never_fall_back_to_a_direct_price(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);
    // claude-opus-4-8 has a direct ai_pricing row; through OpenRouter it is
    // unpriced until the catalog has it, so a missing row cannot undercharge.
    assert!(repo.get_pricing("claude-opus-4-8").await.unwrap().is_some());
    for model in [
        "openrouter/anthropic/claude-opus-4-8",
        "openrouter/claude-opus-4-8",
        "OPENROUTER/anthropic/claude-opus-4-8",
        " openrouter/claude-opus-4-8",
        "openrouter/",
    ] {
        assert_eq!(
            repo.get_pricing_for(model, token_amount(10, 10, 0, 0))
                .await
                .unwrap(),
            None,
            "{model}"
        );
    }
    assert!(matches!(
        repo.set_pricing(
            "openrouter/openai/gpt-test",
            ModelPricing::Tokens {
                input: 0.0,
                output: 0.0,
                cache_read: None,
                cache_write: None,
            },
        )
        .await,
        Err(UsageError::InvalidPricing)
    ));
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn set_pricing_refuses_a_model_with_a_long_tier(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);
    // Raising only the base could leave the long rates below it.
    let result = repo
        .set_pricing(
            "claude-haiku-5-5",
            ModelPricing::Tokens {
                input: 1.0,
                output: 5.0,
                cache_read: Some(0.1),
                cache_write: Some(1.25),
            },
        )
        .await;
    assert!(matches!(result, Err(UsageError::InvalidPricing)));
    let price = repo
        .get_pricing_for("claude-haiku-5-5", token_amount(1, 0, 0, 0))
        .await
        .unwrap();
    assert_eq!(
        price,
        Some(ModelPricing::Tokens {
            input: 0.10,
            output: 0.50,
            cache_read: Some(0.01),
            cache_write: Some(0.125),
        })
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn priced_keys_cover_direct_and_catalog_models(pool: PgPool) {
    insert_catalog_model(&pool, "OpenAI/GPT-Test", 550).await;
    let keys = PgUsageRepo::new(pool).priced_keys().await.unwrap();
    assert!(keys.contains("claude-haiku-5-5"));
    assert!(keys.contains("gpt-6.1-sol:long"));
    assert!(keys.contains("openrouter/openai/gpt-test"));
    assert!(!keys.contains("openrouter/OpenAI/GPT-Test"));
}

fn tokens(pricing: Option<ModelPricing>) -> (f32, f32, f32, f32) {
    let Some(ModelPricing::Tokens {
        input,
        output,
        cache_read,
        cache_write,
    }) = pricing
    else {
        panic!("unpriced: {pricing:?}");
    };
    (input, output, cache_read.unwrap(), cache_write.unwrap())
}

fn close(actual: (f32, f32, f32, f32), expected: (f32, f32, f32, f32)) {
    let pairs = [
        (actual.0, expected.0),
        (actual.1, expected.1),
        (actual.2, expected.2),
        (actual.3, expected.3),
    ];
    for (a, e) in pairs {
        assert!((a - e).abs() < 1e-5, "{actual:?} != {expected:?}");
    }
}

/// The reviewed Claude rows price `vercel/` ids at Vercel's list rates, by
/// any spelling of the prefix, with their per-request tiers.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn vercel_models_price_from_the_gateway_catalog(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);
    for model in [
        "vercel/anthropic/claude-haiku-4.5",
        "Vercel/anthropic/claude-haiku-4.5",
        " vercel/Anthropic/Claude-Haiku-4.5 ",
    ] {
        close(
            tokens(
                repo.get_pricing_for(model, token_amount(10, 10, 0, 0))
                    .await
                    .unwrap(),
            ),
            (1.0, 5.0, 0.1, 1.25),
        );
    }
    // Sonnet 4.5 above 200k prompt tokens: 2x input and cache, 1.5x output.
    close(
        tokens(
            repo.get_pricing_for(
                "vercel/anthropic/claude-sonnet-4.5",
                token_amount(1, 10, 150_000, 50_000),
            )
            .await
            .unwrap(),
        ),
        (6.0, 22.5, 0.6, 7.5),
    );
    close(
        tokens(
            repo.get_pricing_for(
                "vercel/anthropic/claude-sonnet-4.5",
                token_amount(1, 10, 150_000, 49_999),
            )
            .await
            .unwrap(),
        ),
        (3.0, 15.0, 0.3, 3.75),
    );
    // Haiku 5.5 above 100k: 5x every rate.
    close(
        tokens(
            repo.get_pricing_for(
                "vercel/anthropic/claude-haiku-5.5",
                token_amount(100_001, 1, 0, 0),
            )
            .await
            .unwrap(),
        ),
        (0.5, 2.5, 0.05, 0.625),
    );
    close(
        tokens(
            repo.get_pricing("vercel/anthropic/claude-opus-5.5")
                .await
                .unwrap(),
        ),
        (4.0, 20.0, 0.2, 5.0),
    );
    // Other vendors, each from its own row.
    close(
        tokens(
            repo.get_pricing_for("vercel/google/gemini-3.5-flash", token_amount(10, 10, 0, 0))
                .await
                .unwrap(),
        ),
        (1.5, 9.0, 0.15, 1.5),
    );
    // GPT-5.4's tier starts above 271,999 prompt tokens.
    close(
        tokens(
            repo.get_pricing_for("vercel/openai/gpt-5.4", token_amount(271_999, 1, 0, 0))
                .await
                .unwrap(),
        ),
        (2.5, 15.0, 0.25, 2.5),
    );
    close(
        tokens(
            repo.get_pricing_for("vercel/openai/gpt-5.4", token_amount(200_000, 1, 72_000, 0))
                .await
                .unwrap(),
        ),
        (5.0, 22.5, 0.5, 5.0),
    );
    // Grok 4.20 non-reasoning: base cache-read rate below its threshold.
    close(
        tokens(
            repo.get_pricing_for(
                "vercel/spacexai/grok-4.20-non-reasoning-beta",
                token_amount(1_000, 1, 199_000, 0),
            )
            .await
            .unwrap(),
        ),
        (1.25, 2.5, 0.2, 1.25),
    );
    // No published cache rates: billed at the input rate, never below it.
    close(
        tokens(
            repo.get_pricing_for("vercel/openai/o3-pro", token_amount(10, 10, 0, 0))
                .await
                .unwrap(),
        ),
        (20.0, 80.0, 20.0, 20.0),
    );
}

/// A discount on a direct model never reaches the same model through Vercel:
/// Vercel charges its list rate, so the catalog row prices it undiscounted.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn vercel_prices_ignore_direct_discounts(pool: PgPool) {
    sqlx::query!(
        "INSERT INTO ai_pricing_discount (model, input_discount_percent, output_discount_percent)
         VALUES ('claude-haiku-4-5', 50, 50)"
    )
    .execute(&pool)
    .await
    .unwrap();
    let repo = PgUsageRepo::new(pool);
    let direct = tokens(
        repo.get_pricing_for("claude-haiku-4-5", token_amount(1, 1, 0, 0))
            .await
            .unwrap(),
    );
    assert!((direct.0 - 0.5).abs() < 1e-5, "{direct:?}");
    close(
        tokens(
            repo.get_pricing_for(
                "vercel/anthropic/claude-haiku-4.5",
                token_amount(1, 1, 0, 0),
            )
            .await
            .unwrap(),
        ),
        (1.0, 5.0, 0.1, 1.25),
    );
}

/// Another vendor's model through Vercel is unpriced until it has its own
/// row, then priced exactly from it; a `vercel/` id never falls back to a
/// direct row, and `set_pricing` refuses one.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn vercel_models_are_priced_only_from_their_own_row(pool: PgPool) {
    // Gemini 3.8 Flash has a direct row and, since migration
    // `20261128040936`, a catalog row; drop the catalog row so the test can
    // show a `vercel/` id never falls back to the direct one.
    sqlx::query!(
        "DELETE FROM ai_gateway_catalog WHERE gateway = 'vercel' AND model_id = 'google/gemini-3.8-flash'"
    )
    .execute(&pool)
    .await
    .unwrap();
    let repo = PgUsageRepo::new(pool.clone());
    for model in [
        "vercel/openai/gpt-5.5",
        "vercel/google/gemini-3.8-flash",
        "vercel/claude-haiku-4-5",
        "vercel/anthropic/claude-haiku-4-5",
        "vercel/anthropic/claude-fable-5",
        "vercel/",
    ] {
        assert_eq!(
            repo.get_pricing_for(model, token_amount(10, 10, 0, 0))
                .await
                .unwrap(),
            None,
            "{model}"
        );
    }
    sqlx::query!(
        "INSERT INTO ai_gateway_catalog (
            gateway, model_id, display_name, vendor_name, prompt_usd_per_mtok, completion_usd_per_mtok,
            cache_read_usd_per_mtok, cache_write_usd_per_mtok, provider_slugs, source
        ) VALUES
            ('vercel', 'openai/gpt-5.5', 'Test', 'Vendor', 5, 30, 0.5, 5, '{openai}', 'https://example.test'),
            ('vercel', 'google/gemini-3.8-flash', 'Test', 'Vendor', 0.75, 3.75, 0.075, 0.75, '{vertex}', 'https://example.test')"
    )
    .execute(&pool)
    .await
    .unwrap();
    close(
        tokens(
            repo.get_pricing_for("vercel/openai/gpt-5.5", token_amount(10, 10, 0, 0))
                .await
                .unwrap(),
        ),
        (5.0, 30.0, 0.5, 5.0),
    );
    close(
        tokens(
            repo.get_pricing_for("vercel/google/gemini-3.8-flash", token_amount(10, 10, 0, 0))
                .await
                .unwrap(),
        ),
        (0.75, 3.75, 0.075, 0.75),
    );
    assert!(matches!(
        repo.set_pricing(
            "vercel/openai/gpt-5.5",
            ModelPricing::Tokens {
                input: 0.0,
                output: 0.0,
                cache_read: None,
                cache_write: None,
            },
        )
        .await,
        Err(UsageError::InvalidPricing)
    ));
    let keys = repo.priced_keys().await.unwrap();
    assert!(keys.contains("vercel/openai/gpt-5.5"));
    assert!(keys.contains("vercel/anthropic/claude-haiku-4.5"));
    assert!(!keys.contains("vercel/anthropic/claude-fable-5"));
}

/// Direct Sonnet 4.5 bills a prompt over 200k at its long rates.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn sonnet_4_5_direct_has_its_long_tier(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);
    close(
        tokens(
            repo.get_pricing_for("claude-sonnet-4-5", token_amount(200_001, 1, 0, 0))
                .await
                .unwrap(),
        ),
        (6.0, 22.5, 0.6, 7.5),
    );
}

/// The table refuses a row it could not price exactly, and an allowance
/// without zero data retention, providers or a reviewer.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn the_gateway_catalog_refuses_unpriced_or_unreviewed_rows(pool: PgPool) {
    let no_cache_rate = sqlx::query!(
        "INSERT INTO ai_gateway_catalog (
            gateway, model_id, display_name, vendor_name, prompt_usd_per_mtok, completion_usd_per_mtok,
            cache_write_usd_per_mtok, source
        ) VALUES ('vercel', 'openai/gpt-x', 'Test', 'Vendor', 1, 1, 1, 'https://example.test')"
    )
    .execute(&pool)
    .await;
    assert!(no_cache_rate.is_err());
    let no_zdr = sqlx::query!(
        "INSERT INTO ai_gateway_catalog (
            gateway, model_id, display_name, vendor_name, prompt_usd_per_mtok, completion_usd_per_mtok,
            cache_read_usd_per_mtok, cache_write_usd_per_mtok, provider_slugs, zdr,
            source, allowed, verified_at, verified_by
        ) VALUES ('vercel', 'openai/gpt-x', 'Test', 'Vendor', 1, 1, 1, 1, '{openai}', false,
                  'https://example.test', true, NOW(), 'test')"
    )
    .execute(&pool)
    .await;
    assert!(no_zdr.is_err());
    let partial_tier = sqlx::query!(
        "INSERT INTO ai_gateway_catalog (
            gateway, model_id, display_name, vendor_name, prompt_usd_per_mtok, completion_usd_per_mtok,
            cache_read_usd_per_mtok, cache_write_usd_per_mtok,
            long_threshold_tokens, long_prompt_usd_per_mtok, long_completion_usd_per_mtok,
            source
        ) VALUES ('vercel', 'openai/gpt-x', 'Test', 'Vendor', 1, 1, 1, 1, 1000, 2, 2, 'https://example.test')"
    )
    .execute(&pool)
    .await;
    assert!(partial_tier.is_err());
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn credit_usage_roundtrips_and_reprices_without_affecting_tokens(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);
    let mut search = completion(AiFeature::WebSearch, "tavily", 0, 0);
    let amount = UsageAmount::ProviderCredits { credits: 3 };
    search.cost.amount = amount;
    search.cost.price = Price::compute(
        repo.get_pricing("tavily").await.unwrap().unwrap(),
        search.cost.amount,
    );
    repo.insert_usage(&search, true).await.unwrap();
    repo.insert_usage(
        &completion(AiFeature::Chat, "claude-opus-4-8", 1_000_000, 0),
        true,
    )
    .await
    .unwrap();

    let query = UsageApiParams {
        features: vec![AiFeature::WebSearch],
        ..Default::default()
    };
    let rows = repo.query_usage(&query).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].cost.amount, amount);
    let price = rows[0].cost.price.unwrap();
    assert_eq!(
        price.pricing,
        ModelPricing::ProviderCredits { per_credit: 0.008 }
    );
    assert!((price.total - 0.024).abs() < 1e-7);

    repo.set_pricing(
        "tavily",
        ModelPricing::Tokens {
            input: 0.0,
            output: 0.0,
            cache_read: None,
            cache_write: None,
        },
    )
    .await
    .unwrap();
    let rows = repo.query_usage(&query).await.unwrap();
    assert_eq!(rows[0].cost.amount, amount);
    assert!(
        rows[0].cost.price.is_none(),
        "token rates must not price credit usage"
    );

    repo.set_pricing("tavily", ModelPricing::Audio { per_minute: 0.006 })
        .await
        .unwrap();
    let rows = repo.query_usage(&query).await.unwrap();
    assert!(
        rows[0].cost.price.is_none(),
        "audio rates must not price credit usage"
    );

    repo.set_pricing("tavily", ModelPricing::ProviderCredits { per_credit: 0.01 })
        .await
        .unwrap();
    let rows = repo.query_usage(&query).await.unwrap();
    assert_eq!(rows[0].cost.amount, amount);
    let price = rows[0].cost.price.unwrap();
    assert_eq!(
        price.pricing,
        ModelPricing::ProviderCredits { per_credit: 0.01 }
    );
    assert!((price.total - 0.03).abs() < 1e-7);

    let chat = repo
        .query_usage(&UsageApiParams {
            features: vec![AiFeature::Chat],
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(
        chat[0].cost.price.is_none(),
        "repricing another model must not touch chat rows"
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn repricing_cannot_apply_credit_rates_to_token_usage(pool: PgPool) {
    let repo = PgUsageRepo::new(pool);
    repo.insert_usage(
        &completion(AiFeature::Chat, "credit-history", 1_000_000, 0),
        true,
    )
    .await
    .unwrap();
    repo.set_pricing(
        "credit-history",
        ModelPricing::ProviderCredits { per_credit: 0.008 },
    )
    .await
    .unwrap();
    let rows = repo.query_usage(&UsageApiParams::default()).await.unwrap();
    assert!(rows[0].cost.price.is_none());
}
