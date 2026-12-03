use std::collections::BTreeSet;

use macro_db_migrator::MACRO_DB_MIGRATIONS;

use super::*;
use crate::domain::ports::Listing;
use crate::domain::pricing::{CatalogPrice, LongRates};

const MODEL: &str = "openai/gpt-test";

fn id() -> OpenRouterModelId {
    OpenRouterModelId::new(MODEL).unwrap()
}

fn row(allowed: bool, unbilled: &[&str]) -> CatalogRow {
    CatalogRow {
        listing: Listing {
            id: id(),
            name: "GPT Test".to_owned(),
            context_length: Some(400_000),
            supports_tools: true,
        },
        price: CatalogPrice {
            base: Rates {
                prompt: 2_000_000,
                completion: 10_000_000,
                cache_read: Some(200_000),
                cache_write: None,
            },
            long: Some(LongRates {
                threshold_tokens: 272_000,
                rates: Rates {
                    prompt: 4_000_000,
                    completion: 15_000_000,
                    cache_read: Some(400_000),
                    cache_write: None,
                },
            }),
            endpoints: 2,
            unbilled: unbilled
                .iter()
                .map(|s| (*s).to_owned())
                .collect::<BTreeSet<_>>(),
            providers: vec!["host-a".to_owned(), "host-b/fp8".to_owned()],
        },
        fee_bps: 550,
        message_cost_pico: 41_269_490_000,
        tier: Tier::Medium,
        allowed,
    }
}

/// What an operator does after review: allow the model with a record.
async fn operator_allows(pool: &PgPool) {
    sqlx::query!(
        "UPDATE ai_model_catalog
         SET data_policy_ok = TRUE, cache_mode = 'auto', verified_at = NOW(),
             verified_by = 'test', allowed = TRUE, fee_bps = 0, zdr = TRUE,
             reviewed_message_cost_usd = message_cost_usd
         WHERE model_id = $1",
        MODEL,
    )
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn upsert_stores_exact_rates_and_never_grants_an_allowance(pool: PgPool) {
    let repo = PgCatalogRepo::new(pool.clone());
    // Even a row that says allowed is stored not allowed.
    repo.upsert_with(&id(), |existing| {
        assert_eq!(existing, None);
        row(true, &[])
    })
    .await
    .unwrap();
    let stored = sqlx::query!(
        r#"SELECT vendor, prompt_usd_per_mtok::text AS "prompt!",
                  cache_read_usd_per_mtok::text AS "cache_read!", cache_write_usd_per_mtok::text AS cache_write,
                  long_threshold_tokens, long_completion_usd_per_mtok::text AS "long_completion!",
                  message_cost_usd::text AS "message_cost!", tier, allowed, listed, fee_bps
           FROM ai_model_catalog WHERE model_id = $1"#,
        MODEL,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored.vendor, "openai");
    assert_eq!(stored.prompt.parse::<f64>().unwrap(), 2.0);
    assert_eq!(stored.cache_read.parse::<f64>().unwrap(), 0.2);
    assert_eq!(stored.cache_write, None);
    assert_eq!(stored.long_threshold_tokens, Some(272_000));
    assert_eq!(stored.long_completion.parse::<f64>().unwrap(), 15.0);
    assert_eq!(stored.message_cost.parse::<f64>().unwrap(), 0.04126949);
    assert_eq!(stored.tier, "medium");
    assert!(!stored.allowed);
    assert!(stored.listed);
    assert_eq!(stored.fee_bps, 550);
    assert!(repo.allowed_routes().await.unwrap().is_empty());
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn refresh_keeps_operator_decisions_and_can_only_clear_allowed(pool: PgPool) {
    let repo = PgCatalogRepo::new(pool.clone());
    repo.upsert_with(&id(), |_| row(false, &[])).await.unwrap();
    operator_allows(&pool).await;
    assert_eq!(
        repo.allowed_routes().await.unwrap(),
        HashMap::from([(
            "openrouter/openai/gpt-test".to_owned(),
            Route {
                providers: vec!["host-a".to_owned(), "host-b/fp8".to_owned()],
                zdr: true,
                limits: None,
            }
        )])
    );

    // The refresh sees the operator's fee and allowance.
    repo.upsert_with(&id(), |existing| {
        let existing = existing.unwrap();
        assert!(existing.allowed);
        assert_eq!(existing.fee_bps, 0);
        assert_eq!(existing.tier, Tier::Medium);
        assert_eq!(existing.reviewed_message_cost_pico, Some(41_269_490_000));
        let mut next = row(true, &[]);
        next.fee_bps = existing.fee_bps;
        next
    })
    .await
    .unwrap();
    let kept = sqlx::query!(
        "SELECT allowed, data_policy_ok, cache_mode, verified_by, fee_bps FROM ai_model_catalog WHERE model_id = $1",
        MODEL,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(kept.allowed);
    assert!(kept.data_policy_ok);
    assert_eq!(kept.cache_mode, "auto");
    assert_eq!(kept.verified_by.as_deref(), Some("test"));
    assert_eq!(kept.fee_bps, 0);

    // A refresh that clears it wins.
    repo.upsert_with(&id(), |_| row(false, &[])).await.unwrap();
    assert!(repo.allowed_routes().await.unwrap().is_empty());
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn the_table_refuses_an_allowance_without_review_or_with_unbilled_charges(pool: PgPool) {
    let repo = PgCatalogRepo::new(pool.clone());
    repo.upsert_with(&id(), |_| row(false, &[])).await.unwrap();
    let unreviewed = sqlx::query!(
        "UPDATE ai_model_catalog SET allowed = TRUE, data_policy_ok = TRUE WHERE model_id = $1",
        MODEL,
    )
    .execute(&pool)
    .await;
    assert!(unreviewed.is_err());

    repo.upsert_with(&id(), |_| row(false, &["request"]))
        .await
        .unwrap();
    let unbilled = sqlx::query!(
        "UPDATE ai_model_catalog
         SET data_policy_ok = TRUE, verified_at = NOW(), verified_by = 'test', allowed = TRUE
         WHERE model_id = $1",
        MODEL,
    )
    .execute(&pool)
    .await;
    assert!(unbilled.is_err());
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn unlisting_clears_the_allowance(pool: PgPool) {
    let repo = PgCatalogRepo::new(pool.clone());
    repo.upsert_with(&id(), |_| row(false, &[])).await.unwrap();
    operator_allows(&pool).await;
    assert_eq!(repo.listed_count().await.unwrap(), 1);
    assert_eq!(repo.unlist_missing(&[id()]).await.unwrap(), 0);
    assert_eq!(repo.unlist_missing(&[]).await.unwrap(), 1);
    assert_eq!(repo.listed_count().await.unwrap(), 0);
    assert!(repo.allowed_routes().await.unwrap().is_empty());
    // Listed again, it comes back not allowed.
    repo.upsert_with(&id(), |_| row(true, &[])).await.unwrap();
    assert_eq!(repo.listed_count().await.unwrap(), 1);
    assert!(repo.allowed_routes().await.unwrap().is_empty());
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_price_not_refreshed_for_two_days_stops_being_allowed(pool: PgPool) {
    let repo = PgCatalogRepo::new(pool.clone());
    repo.upsert_with(&id(), |_| row(false, &[])).await.unwrap();
    operator_allows(&pool).await;
    assert_eq!(repo.allowed_routes().await.unwrap().len(), 1);
    sqlx::query!(
        "UPDATE ai_model_catalog SET refreshed_at = NOW() - interval '49 hours' WHERE model_id = $1",
        MODEL,
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(repo.allowed_routes().await.unwrap().is_empty());
}
