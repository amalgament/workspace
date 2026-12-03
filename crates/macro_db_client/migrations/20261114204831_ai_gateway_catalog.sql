-- ai_gateway_catalog: the reviewed allowlist and per-model prices for calls
-- sent through an AI gateway other than OpenRouter (Vercel AI Gateway, owner
-- decision 2026-11-14). Usage recorded as "<gateway>/<model_id>"
-- (vercel/anthropic/claude-haiku-4.5) is priced only from here, by its full
-- id: never from a bare-name ai_pricing row and never at a default rate, so
-- every rate a call can use is a column below and none may be NULL.
--
-- Operator data, not refreshed: rows and prices are maintained by hand,
-- after testing each model. A model runs only when allowed,
-- and a row can be allowed only with zero data retention, a provider set and
-- a named reviewer. The agent's gateway sends provider_slugs as Vercel's
-- providerOptions.gateway.order and .only, with zeroDataRetention: true.
SET LOCAL lock_timeout = '5s';

CREATE TABLE ai_gateway_catalog (
    gateway TEXT NOT NULL CHECK (gateway IN ('vercel')),
    -- The gateway's own model id, e.g. "anthropic/claude-haiku-4.5".
    model_id TEXT NOT NULL
        CHECK (model_id ~ '^[^/[:space:]]+/[^[:space:]]+$' AND length(model_id) <= 200),
    -- What the model picker shows: the model's name ("Claude Haiku 4.5") and
    -- the vendor heading it is listed under ("Anthropic").
    display_name TEXT NOT NULL CHECK (display_name <> '' AND length(display_name) <= 100),
    vendor_name TEXT NOT NULL CHECK (vendor_name <> '' AND length(vendor_name) <= 100),
    -- Rates in USD per million tokens, before fee_bps. Cache rates are
    -- required: a model without prompt caching repeats its input rate.
    prompt_usd_per_mtok NUMERIC NOT NULL CHECK (prompt_usd_per_mtok >= 0),
    completion_usd_per_mtok NUMERIC NOT NULL CHECK (completion_usd_per_mtok >= 0),
    cache_read_usd_per_mtok NUMERIC NOT NULL CHECK (cache_read_usd_per_mtok >= 0),
    cache_write_usd_per_mtok NUMERIC NOT NULL CHECK (cache_write_usd_per_mtok >= 0),
    -- A per-request tier: a call whose prompt (uncached input plus cache
    -- reads plus cache writes) is over the threshold uses the long rates.
    long_threshold_tokens BIGINT CHECK (long_threshold_tokens > 0),
    long_prompt_usd_per_mtok NUMERIC CHECK (long_prompt_usd_per_mtok >= 0),
    long_completion_usd_per_mtok NUMERIC CHECK (long_completion_usd_per_mtok >= 0),
    long_cache_read_usd_per_mtok NUMERIC CHECK (long_cache_read_usd_per_mtok >= 0),
    long_cache_write_usd_per_mtok NUMERIC CHECK (long_cache_write_usd_per_mtok >= 0),
    -- The gateway's fee on top of its rates (Vercel charges no token markup).
    fee_bps INTEGER NOT NULL DEFAULT 0 CHECK (fee_bps BETWEEN 0 AND 10000),
    -- The only providers the gateway may serve the model from, in order.
    provider_slugs TEXT[] NOT NULL DEFAULT '{}',
    -- Send zero data retention with every request. Required to allow.
    zdr BOOLEAN NOT NULL DEFAULT true,
    -- Where the rates came from (a public price page or catalog URL).
    source TEXT NOT NULL CHECK (source <> ''),
    -- Operator decisions.
    allowed BOOLEAN NOT NULL DEFAULT false,
    verified_at TIMESTAMPTZ,
    verified_by TEXT,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (gateway, model_id),
    CONSTRAINT ai_gateway_catalog_long_tier_complete CHECK (
        (long_threshold_tokens IS NULL) = (long_prompt_usd_per_mtok IS NULL)
        AND (long_threshold_tokens IS NULL) = (long_completion_usd_per_mtok IS NULL)
        AND (long_threshold_tokens IS NULL) = (long_cache_read_usd_per_mtok IS NULL)
        AND (long_threshold_tokens IS NULL) = (long_cache_write_usd_per_mtok IS NULL)
    ),
    CONSTRAINT ai_gateway_catalog_allowed_needs_review CHECK (
        NOT allowed
        OR (zdr AND cardinality(provider_slugs) > 0
            AND verified_at IS NOT NULL AND verified_by IS NOT NULL AND verified_by <> '')
    )
);

-- Pricing matches ids without case; two rows that differ only by case would
-- make that match ambiguous.
CREATE UNIQUE INDEX ai_gateway_catalog_model_id_lower_idx
    ON ai_gateway_catalog (gateway, lower(model_id));

-- The reviewed allowlist (2026-11-14): every model below was priced from
-- Vercel's catalog (GET https://ai-gateway.vercel.sh/v1/models, global, not
-- regional, prices) and passed one live call with zeroDataRetention=true and
-- tool use, its reported gateway cost equal to the cost priced from these
-- rates. provider_slugs is the provider that served the live call. A missing
-- cache-read or cache-write rate is filled with the input rate (long rates
-- likewise), so a cache dimension is never billed below input. Long tiers
-- apply when a call's prompt (input plus cache reads plus cache writes) is
-- over long_threshold_tokens (the vendor's tier minimum less one). Fable is
-- retained on every provider and -batch and -fast variants are not routed,
-- so none is listed. Further models are added as reviewed rows.
INSERT INTO ai_gateway_catalog (
    gateway, model_id, display_name, vendor_name, prompt_usd_per_mtok, completion_usd_per_mtok,
    cache_read_usd_per_mtok, cache_write_usd_per_mtok,
    long_threshold_tokens, long_prompt_usd_per_mtok, long_completion_usd_per_mtok,
    long_cache_read_usd_per_mtok, long_cache_write_usd_per_mtok,
    provider_slugs, source, allowed, verified_at, verified_by
)
SELECT 'vercel', v.model_id, v.display_name, v.vendor_name, v.prompt, v.completion, v.cache_read, v.cache_write,
       v.long_threshold, v.long_prompt, v.long_completion, v.long_cache_read, v.long_cache_write,
       v.providers::text[], 'https://ai-gateway.vercel.sh/v1/models', true,
       '2026-11-14T00:00:00Z', 'allowlist review 2026-11-14'
FROM (VALUES
    ('alibaba/qwen3-coder-30b-a3b', 'Qwen3 Coder 30B A3B', 'Alibaba', 0.15, 0.6, 0.15, 0.15, NULL, NULL, NULL, NULL, NULL, '{bedrock}'),
    ('alibaba/qwen3-coder-next', 'Qwen3 Coder Next', 'Alibaba', 0.5, 1.2, 0.5, 0.5, NULL, NULL, NULL, NULL, NULL, '{bedrock}'),
    ('alibaba/qwen3.5-flash', 'Qwen3.5 Flash', 'Alibaba', 0.1, 0.4, 0.01, 0.125, NULL, NULL, NULL, NULL, NULL, '{alibaba}'),
    ('alibaba/qwen3.5-plus', 'Qwen3.5 Plus', 'Alibaba', 0.4, 2.4, 0.04, 0.5, 256000, 0.5, 3, 0.05, 0.625, '{alibaba}'),
    ('alibaba/qwen3.6-27b', 'Qwen3.6 27B', 'Alibaba', 0.6, 3.6, 0.6, 0.6, NULL, NULL, NULL, NULL, NULL, '{alibaba}'),
    ('alibaba/qwen3.6-plus', 'Qwen3.6 Plus', 'Alibaba', 0.5, 3, 0.05, 0.625, 255999, 2, 6, 0.2, 2.5, '{alibaba}'),
    ('alibaba/qwen3.7-max', 'Qwen3.7 Max', 'Alibaba', 2.5, 7.5, 0.5, 3.125, NULL, NULL, NULL, NULL, NULL, '{alibaba}'),
    ('alibaba/qwen3.7-plus', 'Qwen3.7 Plus', 'Alibaba', 0.4, 1.6, 0.08, 0.5, 255999, 1.2, 4.8, 0.24, 1.5, '{alibaba}'),
    ('alibaba/qwen3.8-flash', 'Qwen3.8 Flash', 'Alibaba', 0.15, 0.47, 0.016, 0.2, NULL, NULL, NULL, NULL, NULL, '{alibaba}'),
    ('alibaba/qwen3.8-max', 'Qwen3.8 Max', 'Alibaba', 2, 6, 0.25, 2.5, NULL, NULL, NULL, NULL, NULL, '{alibaba}'),
    ('alibaba/qwen3.8-max-0902', 'Qwen3.8 Max 0902', 'Alibaba', 2, 6, 0.25, 2.5, NULL, NULL, NULL, NULL, NULL, '{alibaba}'),
    ('alibaba/qwen3.8-max-prime', 'Qwen3.8 Max Prime', 'Alibaba', 4, 12, 0.5, 5, NULL, NULL, NULL, NULL, NULL, '{alibaba}'),
    ('alibaba/qwen3.8-omni-flash', 'Qwen3.8 Omni Flash', 'Alibaba', 0.15, 0.47, 0.016, 0.15, NULL, NULL, NULL, NULL, NULL, '{alibaba}'),
    ('amazon/nova-2-lite', 'Nova 2 Lite', 'Amazon', 0.33, 2.75, 0.0825, 0.33, NULL, NULL, NULL, NULL, NULL, '{bedrock}'),
    ('amazon/nova-lite', 'Nova Lite', 'Amazon', 0.06, 0.24, 0.015, 0.06, NULL, NULL, NULL, NULL, NULL, '{bedrock}'),
    ('amazon/nova-micro', 'Nova Micro', 'Amazon', 0.035, 0.14, 0.0087, 0.035, NULL, NULL, NULL, NULL, NULL, '{bedrock}'),
    ('amazon/nova-pro', 'Nova Pro', 'Amazon', 0.8, 3.2, 0.2, 0.8, NULL, NULL, NULL, NULL, NULL, '{bedrock}'),
    ('anthropic/claude-haiku-4.5', 'Claude Haiku 4.5', 'Anthropic', 1, 5, 0.1, 1.25, NULL, NULL, NULL, NULL, NULL, '{anthropic}'),
    ('anthropic/claude-haiku-5.5', 'Claude Haiku 5.5', 'Anthropic', 0.1, 0.5, 0.01, 0.125, 100000, 0.5, 2.5, 0.05, 0.625, '{anthropic}'),
    ('anthropic/claude-opus-4.5', 'Claude Opus 4.5', 'Anthropic', 5, 25, 0.5, 6.25, NULL, NULL, NULL, NULL, NULL, '{anthropic}'),
    ('anthropic/claude-opus-4.6', 'Claude Opus 4.6', 'Anthropic', 5, 25, 0.5, 6.25, NULL, NULL, NULL, NULL, NULL, '{anthropic}'),
    ('anthropic/claude-opus-4.7', 'Claude Opus 4.7', 'Anthropic', 5, 25, 0.5, 6.25, NULL, NULL, NULL, NULL, NULL, '{anthropic}'),
    ('anthropic/claude-opus-4.8', 'Claude Opus 4.8', 'Anthropic', 5, 25, 0.5, 6.25, NULL, NULL, NULL, NULL, NULL, '{anthropic}'),
    ('anthropic/claude-opus-5', 'Claude Opus 5', 'Anthropic', 5, 25, 0.5, 6.25, NULL, NULL, NULL, NULL, NULL, '{anthropic}'),
    ('anthropic/claude-opus-5.5', 'Claude Opus 5.5', 'Anthropic', 4, 20, 0.2, 5, NULL, NULL, NULL, NULL, NULL, '{anthropic}'),
    ('anthropic/claude-sonnet-4.5', 'Claude Sonnet 4.5', 'Anthropic', 3, 15, 0.3, 3.75, 200000, 6, 22.5, 0.6, 7.5, '{anthropic}'),
    ('anthropic/claude-sonnet-4.6', 'Claude Sonnet 4.6', 'Anthropic', 3, 15, 0.3, 3.75, NULL, NULL, NULL, NULL, NULL, '{anthropic}'),
    ('anthropic/claude-sonnet-5', 'Claude Sonnet 5', 'Anthropic', 2, 10, 0.2, 2.5, NULL, NULL, NULL, NULL, NULL, '{anthropic}'),
    ('anthropic/claude-sonnet-5.5', 'Claude Sonnet 5.5', 'Anthropic', 2, 10, 0.1, 2.5, NULL, NULL, NULL, NULL, NULL, '{anthropic}'),
    ('fireworks/ember-1', 'Ember 1', 'Fireworks', 3, 15, 0.3, 3, NULL, NULL, NULL, NULL, NULL, '{fireworks}'),
    ('google/gemini-3.5-flash', 'Gemini 3.5 Flash', 'Google', 1.5, 9, 0.15, 1.5, NULL, NULL, NULL, NULL, NULL, '{vertex}'),
    ('meta/llama-3.1-70b', 'Llama 3.1 70B', 'Meta', 0.72, 0.72, 0.72, 0.72, NULL, NULL, NULL, NULL, NULL, '{bedrock}'),
    ('meta/llama-4-maverick', 'Llama 4 Maverick', 'Meta', 0.24, 0.97, 0.24, 0.24, NULL, NULL, NULL, NULL, NULL, '{bedrock}'),
    ('meta/muse-glimmer-30b', 'Muse Glimmer 30B', 'Meta', 0.35, 1.5, 0.04, 0.35, NULL, NULL, NULL, NULL, NULL, '{togetherai}'),
    ('meta/muse-spark-1.1', 'Muse Spark 1.1', 'Meta', 1.25, 4.25, 0.15, 1.25, NULL, NULL, NULL, NULL, NULL, '{meta}'),
    ('meta/muse-spark-1.2', 'Muse Spark 1.2', 'Meta', 1.25, 4.25, 0.15, 1.25, NULL, NULL, NULL, NULL, NULL, '{meta}'),
    ('meta/muse-spark-open', 'Muse Spark Open', 'Meta', 1.25, 4.25, 0.15, 1.25, NULL, NULL, NULL, NULL, NULL, '{baseten}'),
    ('meta/muse-wonder-1.0', 'Muse Wonder 1.0', 'Meta', 4, 20, 0.2, 4, NULL, NULL, NULL, NULL, NULL, '{meta}'),
    ('mistral/codestral', 'Codestral', 'Mistral', 0.3, 0.9, 0.03, 0.3, NULL, NULL, NULL, NULL, NULL, '{mistral}'),
    ('mistral/ministral-14b', 'Ministral 14B', 'Mistral', 0.2, 0.2, 0.02, 0.2, NULL, NULL, NULL, NULL, NULL, '{mistral}'),
    ('mistral/ministral-3b', 'Ministral 3B', 'Mistral', 0.1, 0.1, 0.01, 0.1, NULL, NULL, NULL, NULL, NULL, '{mistral}'),
    ('mistral/ministral-8b', 'Ministral 8B', 'Mistral', 0.15, 0.15, 0.015, 0.15, NULL, NULL, NULL, NULL, NULL, '{mistral}'),
    ('mistral/mistral-large-3', 'Mistral Large 3', 'Mistral', 0.5, 1.5, 0.05, 0.5, NULL, NULL, NULL, NULL, NULL, '{mistral}'),
    ('mistral/mistral-large-4', 'Mistral Large 4', 'Mistral', 0.7, 2.1, 0.07, 0.7, NULL, NULL, NULL, NULL, NULL, '{mistral}'),
    ('mistral/mistral-medium-3.5', 'Mistral Medium 3.5', 'Mistral', 1.5, 7.5, 0.15, 1.5, NULL, NULL, NULL, NULL, NULL, '{mistral}'),
    ('mistral/mistral-small', 'Mistral Small', 'Mistral', 0.15, 0.6, 0.015, 0.15, NULL, NULL, NULL, NULL, NULL, '{mistral}'),
    ('moonshotai/kimi-k2.7-code', 'Kimi K2.7 Code', 'Moonshot AI', 0.95, 4, 0.19, 0.95, NULL, NULL, NULL, NULL, NULL, '{moonshotai}'),
    ('nvidia/nemotron-3-super-120b-a12b', 'Nemotron 3 Super 120B A12B', 'NVIDIA', 0.15, 0.65, 0.15, 0.15, NULL, NULL, NULL, NULL, NULL, '{bedrock}'),
    ('nvidia/nemotron-nano-12b-v2-vl', 'Nemotron Nano 12B V2 VL', 'NVIDIA', 0.2, 0.6, 0.2, 0.2, NULL, NULL, NULL, NULL, NULL, '{bedrock}'),
    ('openai/gpt-4.1', 'GPT-4.1', 'OpenAI', 2, 8, 0.5, 2, NULL, NULL, NULL, NULL, NULL, '{openai}'),
    ('openai/gpt-4.1-mini', 'GPT-4.1 mini', 'OpenAI', 0.4, 1.6, 0.1, 0.4, NULL, NULL, NULL, NULL, NULL, '{openai}'),
    ('openai/gpt-4.1-nano', 'GPT-4.1 nano', 'OpenAI', 0.1, 0.4, 0.03, 0.1, NULL, NULL, NULL, NULL, NULL, '{azure}'),
    ('openai/gpt-4o', 'GPT-4o', 'OpenAI', 2.5, 10, 1.25, 2.5, NULL, NULL, NULL, NULL, NULL, '{openai}'),
    ('openai/gpt-4o-mini', 'GPT-4o mini', 'OpenAI', 0.15, 0.6, 0.075, 0.15, NULL, NULL, NULL, NULL, NULL, '{openai}'),
    ('openai/gpt-5-codex', 'GPT-5 Codex', 'OpenAI', 1.25, 10, 0.13, 1.25, NULL, NULL, NULL, NULL, NULL, '{azure}'),
    ('openai/gpt-5-pro', 'GPT-5 Pro', 'OpenAI', 15, 120, 15, 15, NULL, NULL, NULL, NULL, NULL, '{openai}'),
    ('openai/gpt-5.1-codex', 'GPT-5.1 Codex', 'OpenAI', 1.25, 10, 0.13, 1.25, NULL, NULL, NULL, NULL, NULL, '{azure}'),
    ('openai/gpt-5.1-codex-max', 'GPT-5.1 Codex Max', 'OpenAI', 1.25, 10, 0.125, 1.25, NULL, NULL, NULL, NULL, NULL, '{azure}'),
    ('openai/gpt-5.1-codex-mini', 'GPT-5.1 Codex mini', 'OpenAI', 0.25, 2, 0.03, 0.25, NULL, NULL, NULL, NULL, NULL, '{azure}'),
    ('openai/gpt-5.2-codex', 'GPT-5.2 Codex', 'OpenAI', 1.75, 14, 0.175, 1.75, NULL, NULL, NULL, NULL, NULL, '{azure}'),
    ('openai/gpt-5.2-pro', 'GPT-5.2 Pro', 'OpenAI', 21, 168, 21, 21, NULL, NULL, NULL, NULL, NULL, '{openai}'),
    ('openai/gpt-5.3-codex', 'GPT-5.3 Codex', 'OpenAI', 1.75, 14, 0.175, 1.75, NULL, NULL, NULL, NULL, NULL, '{openai}'),
    ('openai/gpt-5.4', 'GPT-5.4', 'OpenAI', 2.5, 15, 0.25, 2.5, 271999, 5, 22.5, 0.5, 5, '{openai}'),
    ('openai/gpt-5.4-mini', 'GPT-5.4 mini', 'OpenAI', 0.75, 4.5, 0.075, 0.75, NULL, NULL, NULL, NULL, NULL, '{openai}'),
    ('openai/gpt-5.4-nano', 'GPT-5.4 nano', 'OpenAI', 0.2, 1.25, 0.02, 0.2, NULL, NULL, NULL, NULL, NULL, '{openai}'),
    ('openai/gpt-5.4-pro', 'GPT-5.4 Pro', 'OpenAI', 30, 180, 30, 30, 271999, 60, 270, 60, 60, '{openai}'),
    ('openai/gpt-5.5-pro', 'GPT-5.5 Pro', 'OpenAI', 30, 180, 30, 30, 271999, 60, 270, 60, 60, '{openai}'),
    ('openai/gpt-oss-safeguard-120b', 'GPT-OSS Safeguard 120B', 'OpenAI', 0.15, 0.6, 0.15, 0.15, NULL, NULL, NULL, NULL, NULL, '{bedrock}'),
    ('openai/o1', 'o1', 'OpenAI', 15, 60, 7.5, 15, NULL, NULL, NULL, NULL, NULL, '{azure}'),
    ('openai/o3', 'o3', 'OpenAI', 2, 8, 0.5, 2, NULL, NULL, NULL, NULL, NULL, '{openai}'),
    ('openai/o3-mini', 'o3 mini', 'OpenAI', 1.1, 4.4, 0.55, 1.1, NULL, NULL, NULL, NULL, NULL, '{azure}'),
    ('openai/o3-pro', 'o3 Pro', 'OpenAI', 20, 80, 20, 20, NULL, NULL, NULL, NULL, NULL, '{openai}'),
    ('openai/o4-mini', 'o4 mini', 'OpenAI', 1.1, 4.4, 0.275, 1.1, NULL, NULL, NULL, NULL, NULL, '{azure}'),
    ('paperinstruments/ultramarine-1-flash', 'Ultramarine 1 Flash', 'Paper Instruments', 0.15, 0.5, 0.03, 0.15, NULL, NULL, NULL, NULL, NULL, '{fireworks}'),
    ('spacexai/grok-4.20-non-reasoning-beta', 'Grok 4.20 Non-Reasoning Beta', 'xAI', 1.25, 2.5, 0.2, 1.25, 200000, 2.5, 5, 0.4, 2.5, '{xai}'),
    ('spacexai/grok-4.20-reasoning-beta', 'Grok 4.20 Reasoning Beta', 'xAI', 1.25, 2.5, 0.2, 1.25, 200000, 2.5, 5, 0.4, 2.5, '{xai}'),
    ('spacexai/grok-4.3', 'Grok 4.3', 'xAI', 1.25, 2.5, 0.2, 1.25, 200000, 2.5, 5, 0.4, 2.5, '{xai}'),
    ('spacexai/grok-4.5', 'Grok 4.5', 'xAI', 2, 6, 0.3, 2, 200000, 4, 12, 0.6, 4, '{xai}'),
    ('spacexai/grok-4.6', 'Grok 4.6', 'xAI', 2, 6, 0.5, 2, 200000, 4, 12, 1, 4, '{xai}'),
    ('spacexai/grok-4.7', 'Grok 4.7', 'xAI', 2, 6, 0.5, 2, 200000, 4, 12, 1, 4, '{xai}'),
    ('spacexai/grok-build-0.1', 'Grok Build 0.1', 'xAI', 1, 2, 0.2, 1, 200000, 2, 4, 0.4, 2, '{xai}')
) AS v (model_id, display_name, vendor_name, prompt, completion, cache_read, cache_write,
        long_threshold, long_prompt, long_completion, long_cache_read, long_cache_write,
        providers)
ON CONFLICT (gateway, model_id) DO NOTHING;

-- Claude Sonnet 4.5 direct above 200k prompt tokens (1M-context requests):
-- $6 in, $22.50 out, $0.60 cache read, $7.50 cache write. Its usage is
-- recorded per call (agent's ModelSpeed::has_per_call_pricing), so the tier
-- applies to one request's prompt, never a turn's sum.
UPDATE ai_pricing
SET long_threshold_tokens = 200000,
    long_price_per_million_in = 6.0,
    long_price_per_million_out = 22.5,
    long_price_per_million_cache_read = 0.6,
    long_price_per_million_cache_write = 7.5,
    updated_at = NOW()
WHERE model = 'claude-sonnet-4-5';
