//! `ai_model_catalog` in MacroDB.

use std::collections::HashMap;

use sqlx::PgPool;

use crate::domain::model_id::OpenRouterModelId;
use crate::domain::ports::{CatalogError, CatalogRepo, CatalogRow, Existing, Route};
use crate::domain::pricing::{Rates, Tier};
use crate::domain::service::MAX_PRICE_AGE;

#[cfg(test)]
mod test;

/// The catalog over a MacroDB pool.
#[derive(Clone)]
pub struct PgCatalogRepo {
    pool: PgPool,
}

impl PgCatalogRepo {
    /// A repo over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn db(error: sqlx::Error) -> CatalogError {
    CatalogError::Db(rootcause::Report::new(error).into_dynamic())
}

/// A picodollar amount as a bigint column, saturating.
fn bigint(value: u128) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn rate_columns(rates: Option<&Rates>) -> [Option<i64>; 4] {
    let column = |value: u64| Some(i64::try_from(value).unwrap_or(i64::MAX));
    match rates {
        None => [None; 4],
        Some(rates) => [
            column(rates.prompt),
            column(rates.completion),
            rates.cache_read.and_then(column),
            rates.cache_write.and_then(column),
        ],
    }
}

impl CatalogRepo for PgCatalogRepo {
    async fn upsert_with<F>(
        &self,
        id: &OpenRouterModelId,
        write: F,
    ) -> Result<CatalogRow, CatalogError>
    where
        F: FnOnce(Option<Existing>) -> CatalogRow + Send,
    {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let existing = sqlx::query!(
            r#"
            SELECT tier, allowed, fee_bps, provider_slugs,
                   CEIL(measured_message_cost_usd * 1000000000000)::bigint AS measured_pico,
                   CEIL(reviewed_message_cost_usd * 1000000000000)::bigint AS reviewed_pico
            FROM ai_model_catalog
            WHERE model_id = $1
            FOR UPDATE
            "#,
            id.as_str(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .map(|row| Existing {
            // The column's check admits only known tiers; an unknown one is
            // read as the cheapest, so any price change stops allowing it.
            tier: Tier::parse(&row.tier).unwrap_or(Tier::Cheap),
            allowed: row.allowed,
            providers: row.provider_slugs,
            fee_bps: u16::try_from(row.fee_bps).unwrap_or(u16::MAX),
            measured_message_cost_pico: row
                .measured_pico
                .and_then(|pico| u128::try_from(pico).ok()),
            reviewed_message_cost_pico: row
                .reviewed_pico
                .and_then(|pico| u128::try_from(pico).ok()),
        });

        let row = write(existing);
        let [prompt, completion, cache_read, cache_write] = rate_columns(Some(&row.price.base));
        let long = row.price.long;
        let [
            long_prompt,
            long_completion,
            long_cache_read,
            long_cache_write,
        ] = rate_columns(long.as_ref().map(|long| &long.rates));
        let long_threshold =
            long.map(|long| i64::try_from(long.threshold_tokens).unwrap_or(i64::MAX));
        let context_length = row
            .listing
            .context_length
            .and_then(|length| i64::try_from(length).ok());
        let unbilled: Vec<String> = row.price.unbilled.iter().cloned().collect();
        let providers = row.price.providers.clone();
        let endpoints = i32::try_from(row.price.endpoints).unwrap_or(i32::MAX);

        sqlx::query!(
            r#"
            INSERT INTO ai_model_catalog (
                model_id, vendor, name, supports_tools, context_length,
                prompt_usd_per_mtok, completion_usd_per_mtok,
                cache_read_usd_per_mtok, cache_write_usd_per_mtok,
                long_threshold_tokens, long_prompt_usd_per_mtok, long_completion_usd_per_mtok,
                long_cache_read_usd_per_mtok, long_cache_write_usd_per_mtok,
                fee_bps, price_endpoints, unbilled_charges, message_cost_usd, tier,
                provider_slugs, allowed, listed, refreshed_at
            ) VALUES (
                $1, $2, $3, $4, $5,
                $6::bigint::numeric / 1000000, $7::bigint::numeric / 1000000,
                $8::bigint::numeric / 1000000, $9::bigint::numeric / 1000000,
                $10, $11::bigint::numeric / 1000000, $12::bigint::numeric / 1000000,
                $13::bigint::numeric / 1000000, $14::bigint::numeric / 1000000,
                $15, $16, $17, $18::bigint::numeric / 1000000000000, $19,
                $21, FALSE, TRUE, NOW()
            )
            ON CONFLICT (model_id) DO UPDATE SET
                vendor = EXCLUDED.vendor,
                name = EXCLUDED.name,
                supports_tools = EXCLUDED.supports_tools,
                context_length = EXCLUDED.context_length,
                prompt_usd_per_mtok = EXCLUDED.prompt_usd_per_mtok,
                completion_usd_per_mtok = EXCLUDED.completion_usd_per_mtok,
                cache_read_usd_per_mtok = EXCLUDED.cache_read_usd_per_mtok,
                cache_write_usd_per_mtok = EXCLUDED.cache_write_usd_per_mtok,
                long_threshold_tokens = EXCLUDED.long_threshold_tokens,
                long_prompt_usd_per_mtok = EXCLUDED.long_prompt_usd_per_mtok,
                long_completion_usd_per_mtok = EXCLUDED.long_completion_usd_per_mtok,
                long_cache_read_usd_per_mtok = EXCLUDED.long_cache_read_usd_per_mtok,
                long_cache_write_usd_per_mtok = EXCLUDED.long_cache_write_usd_per_mtok,
                price_endpoints = EXCLUDED.price_endpoints,
                unbilled_charges = EXCLUDED.unbilled_charges,
                message_cost_usd = EXCLUDED.message_cost_usd,
                tier = EXCLUDED.tier,
                provider_slugs = EXCLUDED.provider_slugs,
                -- The refresh can only clear an allowance, never grant one.
                allowed = ai_model_catalog.allowed AND $20,
                listed = TRUE,
                refreshed_at = NOW()
            "#,
            id.as_str(),
            id.vendor(),
            row.listing.name,
            row.listing.supports_tools,
            context_length,
            prompt,
            completion,
            cache_read,
            cache_write,
            long_threshold,
            long_prompt,
            long_completion,
            long_cache_read,
            long_cache_write,
            i32::from(row.fee_bps),
            endpoints,
            &unbilled,
            bigint(row.message_cost_pico),
            row.tier.as_str(),
            row.allowed,
            &providers,
        )
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(row)
    }

    async fn listed_count(&self) -> Result<u64, CatalogError> {
        let count = sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "count!" FROM ai_model_catalog WHERE listed"#
        )
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    async fn unlist_missing(&self, present: &[OpenRouterModelId]) -> Result<u64, CatalogError> {
        let present: Vec<String> = present.iter().map(|id| id.as_str().to_owned()).collect();
        let done = sqlx::query!(
            r#"
            UPDATE ai_model_catalog
            SET listed = FALSE, allowed = FALSE, refreshed_at = NOW()
            WHERE listed AND NOT (model_id = ANY($1))
            "#,
            &present,
        )
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(done.rows_affected())
    }

    async fn allowed_routes(&self) -> Result<HashMap<String, Route>, CatalogError> {
        let rows = sqlx::query!(
            r#"
            SELECT 'openrouter/' || model_id AS "route_id!", provider_slugs, zdr
            FROM ai_model_catalog
            WHERE allowed AND listed AND supports_tools AND data_policy_ok
              AND cardinality(unbilled_charges) = 0
              AND cardinality(provider_slugs) > 0
              AND refreshed_at >= NOW() - make_interval(secs => $1)
            "#,
            MAX_PRICE_AGE.as_secs_f64(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        Ok(rows
            .into_iter()
            .map(|row| {
                (
                    row.route_id,
                    Route {
                        providers: row.provider_slugs,
                        zdr: row.zdr,
                        limits: None,
                    },
                )
            })
            .collect())
    }
}
