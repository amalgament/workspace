//! Postgres-backed storage adapter for AI usage and pricing.

#[cfg(test)]
mod test;

use crate::domain::{
    AiFeature, CompletionUsage, LongTier, ModelPricing, Price, Result, TieredPricing, Usage,
    UsageAmount, UsageApiParams, UsageError, UsageRepo, normalize_model_id, openrouter_catalog_id,
    vercel_catalog_id,
};
use macro_user_id::user_id::MacroUserIdStr;
use sqlx::PgPool;

/// The `ai_gateway_catalog.gateway` value for Vercel AI Gateway rows.
const VERCEL_GATEWAY: &str = "vercel";

/// Postgres-backed [`UsageRepo`].
#[derive(Clone)]
pub struct PgUsageRepo {
    inner: PgPool,
}

impl PgUsageRepo {
    /// Create a repo over a connection pool.
    pub fn new(inner: PgPool) -> Self {
        PgUsageRepo { inner }
    }
}

impl UsageRepo for PgUsageRepo {
    async fn insert_usage(&self, usage: &CompletionUsage, count_usage: bool) -> Result<()> {
        let id = macro_uuid::generate_uuid_v7();
        let (
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            audio_seconds,
            provider_credits,
        ) = match usage.cost.amount {
            UsageAmount::Tokens {
                input,
                output,
                cache_read,
                cache_write,
            } => (
                token_column(input),
                token_column(output),
                token_column(cache_read),
                token_column(cache_write),
                None,
                None,
            ),
            UsageAmount::Audio { duration } => (0, 0, 0, 0, Some(duration.as_secs_f64()), None),
            UsageAmount::ProviderCredits { credits } => {
                (0, 0, 0, 0, None, Some(token_column(credits)))
            }
        };
        let (
            per_in,
            per_out,
            per_cache_read,
            per_cache_write,
            per_audio_minute,
            per_provider_credit,
            total,
        ) = match usage.cost.price {
            Some(Price {
                pricing:
                    ModelPricing::Tokens {
                        input,
                        output,
                        cache_read,
                        cache_write,
                    },
                total,
            }) => (
                Some(input),
                Some(output),
                cache_read,
                cache_write,
                None,
                None,
                Some(total),
            ),
            Some(Price {
                pricing: ModelPricing::Audio { per_minute },
                total,
            }) => (
                Some(0.0),
                Some(0.0),
                None,
                None,
                Some(per_minute),
                None,
                Some(total),
            ),
            Some(Price {
                pricing: ModelPricing::ProviderCredits { per_credit },
                total,
            }) => (
                Some(0.0),
                Some(0.0),
                None,
                None,
                None,
                Some(per_credit),
                Some(total),
            ),
            None => (None, None, None, None, None, None, None),
        };

        sqlx::query!(
            r#"
            INSERT INTO ai_usage (
                id, feature, user_id, entity, model,
                input_tokens, output_tokens,
                cache_read_input_tokens, cache_write_input_tokens, audio_seconds,
                provider_credits,
                price_per_million_in, price_per_million_out,
                price_per_million_cache_read, price_per_million_cache_write,
                price_per_audio_minute, price_per_provider_credit, total,
                count_usage, agent_api_key_id, request_id, agent_session_id
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18,
                $19, $20, $21, $22
            )
            "#,
            id,
            usage.feature.to_string(),
            usage.user.as_ref(),
            usage.entity,
            usage.cost.model,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            audio_seconds,
            provider_credits,
            per_in,
            per_out,
            per_cache_read,
            per_cache_write,
            per_audio_minute,
            per_provider_credit,
            total,
            count_usage,
            usage.agent_api_key_id,
            usage.request,
            usage.agent_session_id,
        )
        .execute(&self.inner)
        .await?;

        Ok(())
    }

    async fn get_pricing(&self, model: &str) -> Result<Option<ModelPricing>> {
        if let Some(catalog_id) = vercel_catalog_id(model) {
            return Ok(self
                .gateway_catalog_pricing(VERCEL_GATEWAY, catalog_id)
                .await?
                .map(|tiered| tiered.base));
        }
        let row = sqlx::query!(
            r#"
            SELECT
                price_per_million_in AS "price_per_million_in!",
                price_per_million_out AS "price_per_million_out!",
                price_per_million_cache_read,
                price_per_million_cache_write,
                price_per_audio_minute,
                price_per_provider_credit
            FROM ai_effective_pricing
            WHERE model = $1
            "#,
            normalize_model_id(model),
        )
        .fetch_optional(&self.inner)
        .await?;

        Ok(row.map(
            |r| match (r.price_per_audio_minute, r.price_per_provider_credit) {
                (_, Some(per_credit)) => ModelPricing::ProviderCredits { per_credit },
                (Some(per_minute), None) => ModelPricing::Audio { per_minute },
                (None, None) => ModelPricing::Tokens {
                    input: r.price_per_million_in,
                    output: r.price_per_million_out,
                    cache_read: r.price_per_million_cache_read,
                    cache_write: r.price_per_million_cache_write,
                },
            },
        ))
    }

    async fn priced_keys(&self) -> Result<std::collections::HashSet<String>> {
        let keys = sqlx::query_scalar!(
            r#"
            SELECT model AS "key!" FROM ai_effective_pricing
            UNION
            SELECT 'openrouter/' || lower(model_id) FROM ai_model_catalog
            UNION
            SELECT 'vercel/' || lower(model_id) FROM ai_gateway_catalog WHERE gateway = 'vercel'
            "#
        )
        .fetch_all(&self.inner)
        .await?;
        Ok(keys.into_iter().collect())
    }

    async fn get_pricing_for(
        &self,
        model: &str,
        amount: UsageAmount,
    ) -> Result<Option<ModelPricing>> {
        let model = normalize_model_id(model);
        let tiered = if let Some(catalog_id) = openrouter_catalog_id(model) {
            self.catalog_pricing(catalog_id).await?
        } else if let Some(catalog_id) = vercel_catalog_id(model) {
            self.gateway_catalog_pricing(VERCEL_GATEWAY, catalog_id)
                .await?
        } else {
            self.tiered_pricing(model).await?
        };
        Ok(tiered.map(|tiered| tiered.for_amount(amount)))
    }

    async fn set_pricing(&self, model: &str, pricing: ModelPricing) -> Result<()> {
        let (
            per_in,
            per_out,
            per_cache_read,
            per_cache_write,
            per_audio_minute,
            per_provider_credit,
        ) = match pricing {
            ModelPricing::Tokens {
                input,
                output,
                cache_read,
                cache_write,
            } => (input, output, cache_read, cache_write, None, None),
            ModelPricing::Audio { per_minute } => (0.0, 0.0, None, None, Some(per_minute), None),
            ModelPricing::ProviderCredits { per_credit } => {
                (0.0, 0.0, None, None, None, Some(per_credit))
            }
        };
        let mut tx = self.inner.begin().await?;
        // OpenRouter models are priced only from the catalog, and Vercel
        // models only from the direct row of the same model; a row here
        // would never be read and would only mislead.
        if openrouter_catalog_id(model).is_some() || vercel_catalog_id(model).is_some() {
            return Err(UsageError::InvalidPricing);
        }
        // This sets base rates only. A model with a long tier is repriced by
        // migration, so its long rates can never fall below a new base.
        let has_long_tier = sqlx::query_scalar!(
            r#"SELECT long_threshold_tokens IS NOT NULL AS "long!" FROM ai_pricing WHERE model = $1 FOR UPDATE"#,
            model,
        )
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or(false);
        if has_long_tier {
            return Err(UsageError::InvalidPricing);
        }

        sqlx::query!(
            r#"
            INSERT INTO ai_pricing (
                model, price_per_million_in, price_per_million_out,
                price_per_million_cache_read, price_per_million_cache_write,
                price_per_audio_minute, price_per_provider_credit
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            ON CONFLICT (model) DO UPDATE
            SET price_per_million_in = EXCLUDED.price_per_million_in,
                price_per_million_out = EXCLUDED.price_per_million_out,
                price_per_million_cache_read = EXCLUDED.price_per_million_cache_read,
                price_per_million_cache_write = EXCLUDED.price_per_million_cache_write,
                price_per_audio_minute = EXCLUDED.price_per_audio_minute,
                price_per_provider_credit = EXCLUDED.price_per_provider_credit,
                updated_at = NOW()
            "#,
            model,
            per_in,
            per_out,
            per_cache_read,
            per_cache_write,
            per_audio_minute,
            per_provider_credit,
        )
        .execute(&mut *tx)
        .await?;

        // Recompute the price of every recorded row for this model, at its
        // discounted rates.
        sqlx::query!(
            r#"
            UPDATE ai_usage
            SET price_per_million_in = e.price_per_million_in,
                price_per_million_out = e.price_per_million_out,
                price_per_million_cache_read = e.price_per_million_cache_read,
                price_per_million_cache_write = e.price_per_million_cache_write,
                price_per_audio_minute = e.price_per_audio_minute,
                price_per_provider_credit = e.price_per_provider_credit,
                total = CASE
                    WHEN (ai_usage.audio_seconds IS NULL) <> (e.price_per_audio_minute IS NULL) THEN NULL
                    WHEN (ai_usage.provider_credits IS NULL) <> (e.price_per_provider_credit IS NULL) THEN NULL
                    WHEN ai_usage.cache_read_input_tokens > 0 AND e.price_per_million_cache_read IS NULL THEN NULL
                    WHEN ai_usage.cache_write_input_tokens > 0 AND e.price_per_million_cache_write IS NULL THEN NULL
                    ELSE (ai_usage.input_tokens::real / 1000000.0::real) * e.price_per_million_in
                      + (ai_usage.output_tokens::real / 1000000.0::real) * e.price_per_million_out
                      + (ai_usage.cache_read_input_tokens::real / 1000000.0::real) * COALESCE(e.price_per_million_cache_read, 0)
                      + (ai_usage.cache_write_input_tokens::real / 1000000.0::real) * COALESCE(e.price_per_million_cache_write, 0)
                      + (COALESCE(ai_usage.audio_seconds, 0) / 60.0 * COALESCE(e.price_per_audio_minute, 0))::real
                      + (COALESCE(ai_usage.provider_credits, 0)::double precision * COALESCE(e.price_per_provider_credit, 0))::real
                END
            FROM ai_effective_pricing e
            WHERE ai_usage.model = $1 AND e.model = $1
            "#,
            model,
        )
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(())
    }

    async fn query_usage(&self, params: &UsageApiParams) -> Result<Vec<CompletionUsage>> {
        let users: Vec<String> = params
            .include_users
            .iter()
            .map(|u| u.as_ref().to_string())
            .collect();
        let features: Vec<String> = params.features.iter().map(|f| f.to_string()).collect();

        let rows = sqlx::query!(
            r#"
            SELECT
                feature,
                user_id,
                entity,
                agent_api_key_id,
                request_id,
                agent_session_id,
                model,
                input_tokens,
                output_tokens,
                cache_read_input_tokens,
                cache_write_input_tokens,
                audio_seconds,
                provider_credits,
                price_per_million_in,
                price_per_million_out,
                price_per_million_cache_read,
                price_per_million_cache_write,
                price_per_audio_minute,
                price_per_provider_credit,
                total,
                created_at
            FROM ai_usage
            WHERE ($1::timestamptz IS NULL OR created_at >= $1)
              AND ($2::timestamptz IS NULL OR created_at < $2)
              AND (cardinality($3::text[]) = 0 OR user_id = ANY($3))
              AND (cardinality($4::text[]) = 0 OR feature = ANY($4))
            ORDER BY created_at DESC
            "#,
            params.from,
            params.until,
            &users,
            &features,
        )
        .fetch_all(&self.inner)
        .await?;

        rows.into_iter()
            .map(|r| {
                let feature: AiFeature = r
                    .feature
                    .parse()
                    .map_err(|e| UsageError::Other(anyhow::anyhow!("invalid feature: {e}")))?;
                let user = MacroUserIdStr::try_from(r.user_id)
                    .map_err(|e| UsageError::Other(anyhow::anyhow!("invalid user id: {e}")))?;

                let price = match (r.price_per_million_in, r.price_per_million_out, r.total) {
                    (Some(per_in), Some(per_out), Some(total)) => Some(Price {
                        pricing: match (r.price_per_audio_minute, r.price_per_provider_credit) {
                            (_, Some(per_credit)) => ModelPricing::ProviderCredits { per_credit },
                            (Some(per_minute), None) => ModelPricing::Audio { per_minute },
                            (None, None) => ModelPricing::Tokens {
                                input: per_in,
                                output: per_out,
                                cache_read: r.price_per_million_cache_read,
                                cache_write: r.price_per_million_cache_write,
                            },
                        },
                        total,
                    }),
                    _ => None,
                };

                Ok(CompletionUsage {
                    feature,
                    user,
                    entity: r.entity,
                    agent_api_key_id: r.agent_api_key_id,
                    request: r.request_id,
                    agent_session_id: r.agent_session_id,
                    cost: Usage {
                        amount: match (r.audio_seconds, r.provider_credits) {
                            (Some(seconds), _) => UsageAmount::Audio {
                                duration: std::time::Duration::try_from_secs_f64(seconds)
                                    .map_err(|error| UsageError::Other(error.into()))?,
                            },
                            (None, Some(credits)) => UsageAmount::ProviderCredits {
                                credits: credits.max(0) as u64,
                            },
                            (None, None) => UsageAmount::Tokens {
                                input: r.input_tokens.max(0) as u64,
                                output: r.output_tokens.max(0) as u64,
                                cache_read: r.cache_read_input_tokens.max(0) as u64,
                                cache_write: r.cache_write_input_tokens.max(0) as u64,
                            },
                        },
                        model: r.model,
                        price,
                        created_at: r.created_at,
                    },
                })
            })
            .collect()
    }
}

impl PgUsageRepo {
    /// A direct model's rates with its long tier, from `ai_effective_pricing`.
    async fn tiered_pricing(&self, model: &str) -> Result<Option<TieredPricing>> {
        let row = sqlx::query!(
            r#"
            SELECT
                price_per_million_in AS "price_per_million_in!",
                price_per_million_out AS "price_per_million_out!",
                price_per_million_cache_read,
                price_per_million_cache_write,
                price_per_audio_minute,
                price_per_provider_credit,
                long_threshold_tokens,
                long_price_per_million_in,
                long_price_per_million_out,
                long_price_per_million_cache_read,
                long_price_per_million_cache_write
            FROM ai_effective_pricing
            WHERE model = $1
            "#,
            model,
        )
        .fetch_optional(&self.inner)
        .await?;

        Ok(row.map(|r| {
            if let Some(per_credit) = r.price_per_provider_credit {
                return TieredPricing::flat(ModelPricing::ProviderCredits { per_credit });
            }
            if let Some(per_minute) = r.price_per_audio_minute {
                return TieredPricing::flat(ModelPricing::Audio { per_minute });
            }
            TieredPricing {
                base: ModelPricing::Tokens {
                    input: r.price_per_million_in,
                    output: r.price_per_million_out,
                    cache_read: r.price_per_million_cache_read,
                    cache_write: r.price_per_million_cache_write,
                },
                long: long_tier(
                    r.long_threshold_tokens,
                    r.long_price_per_million_in,
                    r.long_price_per_million_out,
                    r.long_price_per_million_cache_read,
                    r.long_price_per_million_cache_write,
                ),
            }
        }))
    }

    /// A gateway model's billed rates (its catalog rates plus the row's fee)
    /// from `ai_gateway_catalog` by gateway and full id. Every rate is
    /// required by the table, so nothing is defaulted; a model missing from
    /// the catalog is unpriced and never falls back to an `ai_pricing` row.
    async fn gateway_catalog_pricing(
        &self,
        gateway: &str,
        model_id: &str,
    ) -> Result<Option<TieredPricing>> {
        let row = sqlx::query!(
            r#"
            SELECT
                (c.prompt_usd_per_mtok * f.fee)::real AS "input!",
                (c.completion_usd_per_mtok * f.fee)::real AS "output!",
                (c.cache_read_usd_per_mtok * f.fee)::real AS "cache_read!",
                (c.cache_write_usd_per_mtok * f.fee)::real AS "cache_write!",
                c.long_threshold_tokens,
                (c.long_prompt_usd_per_mtok * f.fee)::real AS long_input,
                (c.long_completion_usd_per_mtok * f.fee)::real AS long_output,
                (c.long_cache_read_usd_per_mtok * f.fee)::real AS long_cache_read,
                (c.long_cache_write_usd_per_mtok * f.fee)::real AS long_cache_write
            FROM ai_gateway_catalog c
            CROSS JOIN LATERAL (SELECT 1 + c.fee_bps::numeric / 10000 AS fee) f
            WHERE c.gateway = $1 AND lower(c.model_id) = lower($2)
            -- An exact match wins over a case variant.
            ORDER BY c.model_id = $2 DESC
            LIMIT 1
            "#,
            gateway,
            model_id,
        )
        .fetch_optional(&self.inner)
        .await?;

        Ok(row.map(|r| TieredPricing {
            base: ModelPricing::Tokens {
                input: r.input,
                output: r.output,
                cache_read: Some(r.cache_read),
                cache_write: Some(r.cache_write),
            },
            long: long_tier(
                r.long_threshold_tokens,
                r.long_input,
                r.long_output,
                r.long_cache_read,
                r.long_cache_write,
            ),
        }))
    }

    /// An OpenRouter model's billed rates (its highest provider rates plus
    /// the catalog's fee), from `ai_model_catalog` by its full id. A model
    /// missing from the catalog is unpriced; it never falls back to a direct
    /// `ai_pricing` row.
    async fn catalog_pricing(&self, model_id: &str) -> Result<Option<TieredPricing>> {
        let row = sqlx::query!(
            r#"
            SELECT
                (c.prompt_usd_per_mtok * f.fee)::real AS "input!",
                (c.completion_usd_per_mtok * f.fee)::real AS "output!",
                -- A missing cache rate is billed at input for reads and
                -- 1.25x input for writes (the dearest common write rate), so
                -- a catalog model is never unpriced or billed under cost.
                (COALESCE(c.cache_read_usd_per_mtok, c.prompt_usd_per_mtok) * f.fee)::real AS "cache_read!",
                (COALESCE(c.cache_write_usd_per_mtok, c.prompt_usd_per_mtok * 1.25) * f.fee)::real AS "cache_write!",
                c.long_threshold_tokens,
                (c.long_prompt_usd_per_mtok * f.fee)::real AS long_input,
                (c.long_completion_usd_per_mtok * f.fee)::real AS long_output,
                (COALESCE(c.long_cache_read_usd_per_mtok, c.long_prompt_usd_per_mtok) * f.fee)::real AS long_cache_read,
                (COALESCE(c.long_cache_write_usd_per_mtok, c.long_prompt_usd_per_mtok * 1.25) * f.fee)::real AS long_cache_write
            FROM ai_model_catalog c
            CROSS JOIN LATERAL (SELECT 1 + c.fee_bps::numeric / 10000 AS fee) f
            WHERE lower(c.model_id) = lower($1)
            -- An exact match wins over a case variant.
            ORDER BY c.model_id = $1 DESC
            LIMIT 1
            "#,
            model_id,
        )
        .fetch_optional(&self.inner)
        .await?;

        Ok(row.map(|r| TieredPricing {
            base: ModelPricing::Tokens {
                input: r.input,
                output: r.output,
                cache_read: Some(r.cache_read),
                cache_write: Some(r.cache_write),
            },
            long: long_tier(
                r.long_threshold_tokens,
                r.long_input,
                r.long_output,
                r.long_cache_read,
                r.long_cache_write,
            ),
        }))
    }
}

/// A long tier from its nullable columns. The table's check keeps threshold,
/// input and output all set or all null; a row that breaks it has no tier.
fn long_tier(
    threshold: Option<i64>,
    input: Option<f32>,
    output: Option<f32>,
    cache_read: Option<f32>,
    cache_write: Option<f32>,
) -> Option<LongTier> {
    let threshold_tokens = u64::try_from(threshold?).ok()?;
    Some(LongTier {
        threshold_tokens,
        pricing: ModelPricing::Tokens {
            input: input?,
            output: output?,
            cache_read,
            cache_write,
        },
    })
}

/// Token and credit counts are `BIGINT`; a count past `i64::MAX` saturates.
fn token_column(tokens: u64) -> i64 {
    i64::try_from(tokens).unwrap_or(i64::MAX)
}

// The domain error stays sqlx-free; this adapter owns the mapping so `?`
// works on sqlx results throughout the crate's outbound code. The raw sqlx
// error travels inside the report.
impl From<sqlx::Error> for crate::domain::ports::UsageError {
    fn from(e: sqlx::Error) -> Self {
        Self::Db(rootcause::report!(e).into_dynamic())
    }
}
