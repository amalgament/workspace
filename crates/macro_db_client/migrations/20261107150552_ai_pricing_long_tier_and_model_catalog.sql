-- Two pricing changes for Amalgament billing (ai_usage.total feeds the charge).
--
-- 1. A per-request long-context tier on ai_pricing. Some models bill the
--    whole request at higher rates once its prompt (uncached input plus cache
--    reads plus cache writes) passes a threshold. Claude Haiku 5.5 bills 5x
--    above 100k prompt tokens (https://platform.claude.com/docs/en/about-claude/pricing,
--    read 2026-11-06 and 2026-11-07). A flat row undercharged those calls
--    by 80%. The long rates apply when the prompt is strictly over
--    long_threshold_tokens; all four long columns are NULL for a flat model.
--
-- 2. ai_model_catalog: OpenRouter models, refreshed daily from
--    https://openrouter.ai/api/v1/models and each model's /endpoints. Usage
--    recorded as "openrouter/<model_id>" is priced only from here, by its
--    full id, never from a bare-name ai_pricing row. Each model gets a small
--    provider set (provider_slugs) that requests are pinned to; its rates are
--    the highest in that set, so a charge is never below our cost, and
--    fee_bps adds OpenRouter's credit-purchase fee on top. A model runs
--    only when an operator has allowed it (allowed, data_policy_ok, with
--    verified_at and verified_by); the refresh never sets those.
SET LOCAL lock_timeout = '5s';

ALTER TABLE ai_pricing
    ADD COLUMN long_threshold_tokens BIGINT CHECK (long_threshold_tokens > 0),
    ADD COLUMN long_price_per_million_in REAL
        CHECK (long_price_per_million_in >= 0 AND long_price_per_million_in < 'Infinity'::real),
    ADD COLUMN long_price_per_million_out REAL
        CHECK (long_price_per_million_out >= 0 AND long_price_per_million_out < 'Infinity'::real),
    ADD COLUMN long_price_per_million_cache_read REAL
        CHECK (long_price_per_million_cache_read >= 0 AND long_price_per_million_cache_read < 'Infinity'::real),
    ADD COLUMN long_price_per_million_cache_write REAL
        CHECK (long_price_per_million_cache_write >= 0 AND long_price_per_million_cache_write < 'Infinity'::real),
    ADD CONSTRAINT ai_pricing_long_tier_complete CHECK (
        (long_threshold_tokens IS NULL) = (long_price_per_million_in IS NULL)
        AND (long_threshold_tokens IS NULL) = (long_price_per_million_out IS NULL)
        AND (long_threshold_tokens IS NOT NULL
             OR (long_price_per_million_cache_read IS NULL AND long_price_per_million_cache_write IS NULL))
    );

-- New columns go at the end so CREATE OR REPLACE keeps the view's existing
-- columns. The discount applies to long rates exactly as to base rates.
CREATE OR REPLACE VIEW ai_effective_pricing AS
SELECT
    p.model,
    (p.price_per_million_in::numeric * f.input)::real AS price_per_million_in,
    (p.price_per_million_out::numeric * f.output)::real AS price_per_million_out,
    (p.price_per_million_cache_read::numeric * f.input)::real AS price_per_million_cache_read,
    (p.price_per_million_cache_write::numeric * f.input)::real AS price_per_million_cache_write,
    (p.price_per_audio_minute::numeric * f.input)::real AS price_per_audio_minute,
    p.long_threshold_tokens,
    (p.long_price_per_million_in::numeric * f.input)::real AS long_price_per_million_in,
    (p.long_price_per_million_out::numeric * f.output)::real AS long_price_per_million_out,
    (p.long_price_per_million_cache_read::numeric * f.input)::real AS long_price_per_million_cache_read,
    (p.long_price_per_million_cache_write::numeric * f.input)::real AS long_price_per_million_cache_write
FROM ai_pricing p
LEFT JOIN ai_pricing_discount d ON d.model = p.model
CROSS JOIN LATERAL (
    SELECT
        1 - COALESCE(d.input_discount_percent, 0) / 100 AS input,
        1 - COALESCE(d.output_discount_percent, 0) / 100 AS output
) f;

-- Haiku 5.5 above 100k prompt tokens: $0.50 in, $2.50 out, $0.05 cache read,
-- $0.625 cache write (5x each base rate).
UPDATE ai_pricing
SET long_threshold_tokens = 100000,
    long_price_per_million_in = 0.50,
    long_price_per_million_out = 2.50,
    long_price_per_million_cache_read = 0.05,
    long_price_per_million_cache_write = 0.625,
    updated_at = NOW()
WHERE model = 'claude-haiku-5-5';

CREATE TABLE ai_model_catalog (
    -- OpenRouter's id, e.g. "openai/gpt-5.6". Usage records "openrouter/" || model_id.
    model_id TEXT PRIMARY KEY
        CHECK (model_id ~ '^[^/[:space:]]+/[^[:space:]]+$' AND length(model_id) <= 200),
    vendor TEXT NOT NULL CHECK (vendor <> ''),
    name TEXT NOT NULL,
    supports_tools BOOLEAN NOT NULL,
    context_length BIGINT CHECK (context_length > 0),
    -- Provider rates in USD per million tokens, before fee_bps.
    prompt_usd_per_mtok NUMERIC NOT NULL CHECK (prompt_usd_per_mtok >= 0),
    completion_usd_per_mtok NUMERIC NOT NULL CHECK (completion_usd_per_mtok >= 0),
    cache_read_usd_per_mtok NUMERIC CHECK (cache_read_usd_per_mtok >= 0),
    cache_write_usd_per_mtok NUMERIC CHECK (cache_write_usd_per_mtok >= 0),
    long_threshold_tokens BIGINT CHECK (long_threshold_tokens > 0),
    long_prompt_usd_per_mtok NUMERIC CHECK (long_prompt_usd_per_mtok >= 0),
    long_completion_usd_per_mtok NUMERIC CHECK (long_completion_usd_per_mtok >= 0),
    long_cache_read_usd_per_mtok NUMERIC CHECK (long_cache_read_usd_per_mtok >= 0),
    long_cache_write_usd_per_mtok NUMERIC CHECK (long_cache_write_usd_per_mtok >= 0),
    -- OpenRouter's fee on bought credits (550 = 5.5%); 0 for a BYOK route.
    fee_bps INTEGER NOT NULL CHECK (fee_bps BETWEEN 0 AND 10000),
    -- How many provider endpoints the highest rates were taken over.
    price_endpoints INTEGER NOT NULL CHECK (price_endpoints >= 0),
    -- The providers a request may use (OpenRouter endpoint tags), cheapest
    -- first: the request sends them as provider.only with no fallbacks, and
    -- the rates above are the highest among them.
    provider_slugs TEXT[] NOT NULL DEFAULT '{}',
    -- Operator decision: send zdr (zero data retention) with every request.
    zdr BOOLEAN NOT NULL DEFAULT false,
    -- Charges a provider lists that usage cannot bill (a per-request fee, a
    -- per-image price): such a model is never allowed.
    unbilled_charges TEXT[] NOT NULL DEFAULT '{}',
    -- Billed cost (fee included) of one standard chat message shape:
    -- 8 uncached input, 12.2k cache write, 153.6k cache read, 1.7k output.
    message_cost_usd NUMERIC NOT NULL CHECK (message_cost_usd >= 0),
    -- Measured in an eval, when one was run; the tier follows it when set.
    measured_message_cost_usd NUMERIC CHECK (measured_message_cost_usd >= 0),
    -- message_cost_usd when an operator allowed the model. A refresh whose
    -- estimate passes 1.25x of it clears the allowance for a new review.
    reviewed_message_cost_usd NUMERIC CHECK (reviewed_message_cost_usd >= 0),
    tier TEXT NOT NULL CHECK (tier IN ('cheap', 'medium', 'expensive', 'premium')),
    -- Operator decisions. The refresh never sets these to true.
    allowed BOOLEAN NOT NULL DEFAULT false,
    data_policy_ok BOOLEAN NOT NULL DEFAULT false,
    cache_mode TEXT NOT NULL DEFAULT 'unverified'
        CHECK (cache_mode IN ('auto', 'cache_control', 'none', 'unverified')),
    verified_at TIMESTAMPTZ,
    verified_by TEXT,
    -- False once the model leaves OpenRouter's list; it is then never allowed.
    listed BOOLEAN NOT NULL DEFAULT true,
    refreshed_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT ai_model_catalog_long_tier_complete CHECK (
        (long_threshold_tokens IS NULL) = (long_prompt_usd_per_mtok IS NULL)
        AND (long_threshold_tokens IS NULL) = (long_completion_usd_per_mtok IS NULL)
        AND (long_threshold_tokens IS NOT NULL
             OR (long_cache_read_usd_per_mtok IS NULL AND long_cache_write_usd_per_mtok IS NULL))
    ),
    CONSTRAINT ai_model_catalog_allowed_needs_review CHECK (
        NOT allowed
        OR (listed AND supports_tools AND data_policy_ok AND cardinality(unbilled_charges) = 0
            AND cardinality(provider_slugs) > 0 AND reviewed_message_cost_usd IS NOT NULL
            AND verified_at IS NOT NULL AND verified_by IS NOT NULL AND verified_by <> '')
    )
);

CREATE INDEX ai_model_catalog_allowed_idx ON ai_model_catalog (model_id) WHERE allowed;
-- Pricing matches ids without case; two rows that differ only by case
-- would make that match ambiguous.
CREATE UNIQUE INDEX ai_model_catalog_model_id_lower_idx ON ai_model_catalog (lower(model_id));
