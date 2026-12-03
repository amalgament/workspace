-- ai_gateway_catalog: each model's context window and output limit, reviewed
-- data like its rates. A funded call whose prompt cannot be counted is held
-- for the model's own window (the provider refuses a larger prompt), and its
-- output limit caps max_tokens on the wire. Read only from here, never from
-- the gateway at runtime: a changed live value moves no hold until a new
-- migration reviews it.
--
-- Also the reviewed allowlist changes of 2026-11-19 (below): Llama on
-- bedrock and every non-Claude row outside the short lineup no longer
-- allowed, the capability-test candidates added, and the six that passed
-- allowed.
--
-- Two nullable columns, two checks and row updates by id. The table has
-- about ninety rows; the lock is held for milliseconds.
SET LOCAL lock_timeout = '5s';

ALTER TABLE ai_gateway_catalog
    ADD COLUMN context_window_tokens BIGINT,
    ADD COLUMN max_output_tokens BIGINT;

COMMENT ON COLUMN ai_gateway_catalog.context_window_tokens IS
    'Largest prompt the pinned provider accepts, in tokens (its endpoint context_length on the gateway). Bounds an uncounted funded prompt.';
COMMENT ON COLUMN ai_gateway_catalog.max_output_tokens IS
    'Most output the pinned provider generates, in tokens (its endpoint max_completion_tokens). Caps max_tokens on the wire.';

-- Values from Vercel's public per-model endpoint listing, fetched
-- 2026-11-19T06:19:46Z: GET https://ai-gateway.vercel.sh/v1/models/<id>/endpoints,
-- the endpoint whose provider_name is the row's provider_slugs entry
-- (context_length and max_completion_tokens; every row has one slug). Each
-- value matched the model's entry in GET https://ai-gateway.vercel.sh/v1/models
-- (context_window, max_tokens) on the same date.
UPDATE ai_gateway_catalog AS c
SET context_window_tokens = v.window_tokens,
    max_output_tokens = v.output_tokens,
    updated_at = NOW()
FROM (VALUES
    ('alibaba/qwen3-coder-30b-a3b', 262144, 8192),
    ('alibaba/qwen3-coder-next', 256000, 256000),
    ('alibaba/qwen3.5-flash', 1000000, 64000),
    ('alibaba/qwen3.5-plus', 1000000, 64000),
    ('alibaba/qwen3.6-27b', 256000, 256000),
    ('alibaba/qwen3.6-plus', 1000000, 64000),
    ('alibaba/qwen3.7-max', 991000, 64000),
    ('alibaba/qwen3.7-plus', 1000000, 64000),
    ('alibaba/qwen3.8-flash', 991000, 128000),
    ('alibaba/qwen3.8-max', 1000000, 128000),
    ('alibaba/qwen3.8-max-0902', 991000, 128000),
    ('alibaba/qwen3.8-max-prime', 1000000, 131072),
    ('alibaba/qwen3.8-omni-flash', 1000000, 131072),
    ('amazon/nova-2-lite', 1000000, 1000000),
    ('amazon/nova-lite', 300000, 8192),
    ('amazon/nova-micro', 128000, 8192),
    ('amazon/nova-pro', 300000, 8192),
    ('anthropic/claude-haiku-4.5', 200000, 64000),
    ('anthropic/claude-haiku-5.5', 1000000, 128000),
    ('anthropic/claude-opus-4.5', 200000, 64000),
    ('anthropic/claude-opus-4.6', 1000000, 128000),
    ('anthropic/claude-opus-4.7', 1000000, 128000),
    ('anthropic/claude-opus-4.8', 1000000, 128000),
    ('anthropic/claude-opus-5', 1000000, 128000),
    ('anthropic/claude-opus-5.5', 1000000, 128000),
    ('anthropic/claude-sonnet-4.5', 1000000, 64000),
    ('anthropic/claude-sonnet-4.6', 1000000, 128000),
    ('anthropic/claude-sonnet-5', 1000000, 128000),
    ('anthropic/claude-sonnet-5.5', 1000000, 128000),
    ('fireworks/ember-1', 1048576, 1048576),
    ('google/gemini-3.5-flash', 1000000, 64000),
    ('meta/llama-3.1-70b', 128000, 8192),
    ('meta/llama-4-maverick', 128000, 8192),
    ('meta/muse-glimmer-30b', 131072, 131072),
    ('meta/muse-spark-1.1', 1048576, 1048576),
    ('meta/muse-spark-1.2', 1048576, 1048576),
    ('meta/muse-spark-open', 1048576, 1048576),
    ('meta/muse-wonder-1.0', 1048576, 1048576),
    ('mistral/codestral', 128000, 4000),
    ('mistral/ministral-14b', 262144, 256000),
    ('mistral/ministral-3b', 131072, 4000),
    ('mistral/ministral-8b', 262144, 4000),
    ('mistral/mistral-large-3', 262144, 256000),
    ('mistral/mistral-large-4', 1048576, 262144),
    ('mistral/mistral-medium-3.5', 262144, 256000),
    ('mistral/mistral-small', 262144, 4000),
    ('moonshotai/kimi-k2.7-code', 256000, 32768),
    ('nvidia/nemotron-3-super-120b-a12b', 256000, 32000),
    ('nvidia/nemotron-nano-12b-v2-vl', 131072, 131072),
    ('openai/gpt-4.1', 1047576, 32768),
    ('openai/gpt-4.1-mini', 1047576, 32768),
    ('openai/gpt-4.1-nano', 1047576, 32768),
    ('openai/gpt-4o', 128000, 16384),
    ('openai/gpt-4o-mini', 128000, 16384),
    ('openai/gpt-5-codex', 400000, 128000),
    ('openai/gpt-5-pro', 400000, 272000),
    ('openai/gpt-5.1-codex', 400000, 128000),
    ('openai/gpt-5.1-codex-max', 400000, 128000),
    ('openai/gpt-5.1-codex-mini', 400000, 128000),
    ('openai/gpt-5.2-codex', 400000, 128000),
    ('openai/gpt-5.2-pro', 400000, 128000),
    ('openai/gpt-5.3-codex', 400000, 128000),
    ('openai/gpt-5.4', 1050000, 128000),
    ('openai/gpt-5.4-mini', 400000, 128000),
    ('openai/gpt-5.4-nano', 400000, 128000),
    ('openai/gpt-5.4-pro', 1050000, 128000),
    ('openai/gpt-5.5-pro', 1000000, 128000),
    ('openai/gpt-oss-safeguard-120b', 128000, 16000),
    ('openai/o1', 200000, 100000),
    ('openai/o3', 200000, 100000),
    ('openai/o3-mini', 200000, 100000),
    ('openai/o3-pro', 200000, 100000),
    ('openai/o4-mini', 200000, 100000),
    ('paperinstruments/ultramarine-1-flash', 1048576, 131000),
    ('spacexai/grok-4.20-non-reasoning-beta', 2000000, 2000000),
    ('spacexai/grok-4.20-reasoning-beta', 2000000, 2000000),
    ('spacexai/grok-4.3', 1000000, 1000000),
    ('spacexai/grok-4.5', 500000, 500000),
    ('spacexai/grok-4.6', 500000, 500000),
    ('spacexai/grok-4.7', 500000, 500000),
    ('spacexai/grok-build-0.1', 256000, 256000)
) AS v (model_id, window_tokens, output_tokens)
WHERE c.gateway = 'vercel' AND c.model_id = v.model_id;

-- Owner decision 2026-11-19: Llama on bedrock is no longer offered. A live
-- probe of llama-4-maverick on bedrock answered (and billed) a prompt over
-- its window, so its window is no bound. The rows stay, not allowed, so a
-- later review can re-allow them.
UPDATE ai_gateway_catalog
SET allowed = false, updated_at = NOW()
WHERE gateway = 'vercel' AND model_id IN ('meta/llama-3.1-70b', 'meta/llama-4-maverick');

-- Owner decision 2026-11-19: the non-Claude lineup is a short list of capable
-- models, not every cheap one. Every other non-Claude row is no longer
-- offered, named one by one (no prefix filter); the rows stay for a later
-- review. The model capability test (one production chat turn with tools,
-- owner run 2026-11-19) decided the rest: alibaba/qwen3-coder-next and
-- google/gemini-3.5-flash failed it and are no longer allowed either.
UPDATE ai_gateway_catalog
SET allowed = false, updated_at = NOW()
WHERE gateway = 'vercel' AND model_id IN (
    'alibaba/qwen3-coder-next',
    'google/gemini-3.5-flash',
    'alibaba/qwen3-coder-30b-a3b',
    'alibaba/qwen3.5-flash',
    'alibaba/qwen3.5-plus',
    'alibaba/qwen3.6-27b',
    'alibaba/qwen3.6-plus',
    'alibaba/qwen3.7-max',
    'alibaba/qwen3.7-plus',
    'alibaba/qwen3.8-flash',
    'alibaba/qwen3.8-max',
    'alibaba/qwen3.8-max-0902',
    'alibaba/qwen3.8-max-prime',
    'alibaba/qwen3.8-omni-flash',
    'amazon/nova-2-lite',
    'amazon/nova-lite',
    'amazon/nova-micro',
    'amazon/nova-pro',
    'fireworks/ember-1',
    'meta/muse-glimmer-30b',
    'meta/muse-spark-1.1',
    'meta/muse-spark-1.2',
    'meta/muse-spark-open',
    'meta/muse-wonder-1.0',
    'mistral/codestral',
    'mistral/ministral-14b',
    'mistral/ministral-3b',
    'mistral/ministral-8b',
    'mistral/mistral-large-3',
    'mistral/mistral-medium-3.5',
    'mistral/mistral-small',
    'moonshotai/kimi-k2.7-code',
    'nvidia/nemotron-3-super-120b-a12b',
    'nvidia/nemotron-nano-12b-v2-vl',
    'openai/gpt-4.1',
    'openai/gpt-4.1-mini',
    'openai/gpt-4.1-nano',
    'openai/gpt-4o',
    'openai/gpt-4o-mini',
    'openai/gpt-5-codex',
    'openai/gpt-5-pro',
    'openai/gpt-5.1-codex',
    'openai/gpt-5.1-codex-max',
    'openai/gpt-5.1-codex-mini',
    'openai/gpt-5.2-codex',
    'openai/gpt-5.2-pro',
    'openai/gpt-5.3-codex',
    'openai/gpt-5.4',
    'openai/gpt-5.4-nano',
    'openai/gpt-5.4-pro',
    'openai/gpt-5.5-pro',
    'openai/gpt-oss-safeguard-120b',
    'openai/o1',
    'openai/o3',
    'openai/o3-mini',
    'openai/o3-pro',
    'openai/o4-mini',
    'paperinstruments/ultramarine-1-flash',
    'spacexai/grok-4.20-non-reasoning-beta',
    'spacexai/grok-4.20-reasoning-beta',
    'spacexai/grok-4.3',
    'spacexai/grok-4.5',
    'spacexai/grok-4.6',
    'spacexai/grok-4.7',
    'spacexai/grok-build-0.1'
);

-- Capability-test candidates, US-hosted with zero data retention, never on
-- the lab's own endpoint, added not allowed; the ones that passed are
-- allowed below. Prices and limits are the pinned provider's, from
-- GET https://ai-gateway.vercel.sh/v1/models/<id>/endpoints on 2026-11-19; a
-- missing cache-write rate repeats the input rate, as in the seed.
INSERT INTO ai_gateway_catalog (
    gateway, model_id, display_name, vendor_name, prompt_usd_per_mtok, completion_usd_per_mtok,
    cache_read_usd_per_mtok, cache_write_usd_per_mtok, provider_slugs, zdr, source,
    context_window_tokens, max_output_tokens, allowed
)
SELECT 'vercel', v.model_id, v.display_name, v.vendor_name, v.prompt, v.completion,
       v.cache_read, v.cache_write, v.providers::text[], true,
       'https://ai-gateway.vercel.sh/v1/models/' || v.model_id || '/endpoints',
       v.window_tokens, v.output_tokens, false
FROM (VALUES
    ('deepseek/deepseek-v4.1-flash-1017', 'DeepSeek V4.1 Flash 1017', 'DeepSeek', 0.3, 1.2, 0.007, 0.3, '{baseten}', 1048576, 262144),
    ('deepseek/deepseek-v4-pro-0813', 'DeepSeek V4 Pro 0813', 'DeepSeek', 1.32, 3.96, 0.132, 1.32, '{baseten}', 1048600, 1048600),
    ('zai/glm-5.3', 'GLM 5.3', 'Z.ai', 1.4, 4.4, 0.14, 1.4, '{baseten}', 1000000, 1000000),
    ('zai/glm-5.3-flash', 'GLM 5.3 Flash', 'Z.ai', 0.15, 0.5, 0.03, 0.15, '{baseten}', 1000000, 131000),
    ('minimax/minimax-m3', 'MiniMax M3', 'MiniMax', 0.3, 1.2, 0.06, 0.3, '{fireworks}', 512000, 512000)
) AS v (model_id, display_name, vendor_name, prompt, completion, cache_read, cache_write,
        providers, window_tokens, output_tokens)
ON CONFLICT (gateway, model_id) DO NOTHING;

-- The non-Claude lineup: the models that passed the capability test, each on
-- its pinned slug. zai/glm-5.3-flash stays not allowed: baseten was at
-- capacity (HTTP 429), so it was not tested; a passing retest allows it.
-- Fail closed: a row is allowed only while it is still exactly what was
-- tested and reviewed: the same pinned provider, every token rate, the fee,
-- both limits, no long price tier, and zero data retention. A row
-- that differs (one that existed before this migration, so its insert above
-- was skipped, or one changed by hand) stops the migration.
DO $$
DECLARE allowed_rows integer;
BEGIN
    UPDATE ai_gateway_catalog AS c
    SET allowed = true, verified_at = '2026-11-19T00:00:00Z',
        verified_by = 'capability test 2026-11-19, owner run', updated_at = NOW()
    FROM (VALUES
        ('deepseek/deepseek-v4.1-flash-1017', '{baseten}'::text[], 0.3, 1.2, 0.007, 0.3, 1048576, 262144),
        ('deepseek/deepseek-v4-pro-0813', '{baseten}'::text[], 1.32, 3.96, 0.132, 1.32, 1048600, 1048600),
        ('zai/glm-5.3', '{baseten}'::text[], 1.4, 4.4, 0.14, 1.4, 1000000, 1000000),
        ('minimax/minimax-m3', '{fireworks}'::text[], 0.3, 1.2, 0.06, 0.3, 512000, 512000),
        ('mistral/mistral-large-4', '{mistral}'::text[], 0.7, 2.1, 0.07, 0.7, 1048576, 262144),
        ('openai/gpt-5.4-mini', '{openai}'::text[], 0.75, 4.5, 0.075, 0.75, 400000, 128000)
    ) AS v (model_id, providers, prompt, completion, cache_read, cache_write,
            window_tokens, output_tokens)
    WHERE c.gateway = 'vercel' AND c.model_id = v.model_id
      AND c.provider_slugs = v.providers
      AND c.prompt_usd_per_mtok = v.prompt AND c.completion_usd_per_mtok = v.completion
      AND c.cache_read_usd_per_mtok = v.cache_read AND c.cache_write_usd_per_mtok = v.cache_write
      AND c.fee_bps = 0
      AND c.context_window_tokens = v.window_tokens AND c.max_output_tokens = v.output_tokens
      AND c.long_threshold_tokens IS NULL AND c.long_prompt_usd_per_mtok IS NULL
      AND c.long_completion_usd_per_mtok IS NULL AND c.long_cache_read_usd_per_mtok IS NULL
      AND c.long_cache_write_usd_per_mtok IS NULL
      AND c.zdr;
    GET DIAGNOSTICS allowed_rows = ROW_COUNT;
    IF allowed_rows <> 6 THEN
        RAISE EXCEPTION 'capability-test lineup: expected 6 rows exactly as tested (provider, rates, fee, limits, no long tier, zero data retention), found %', allowed_rows;
    END IF;
END $$;

-- Values no real model has: a window under 8k, an output limit under 1k, or
-- an output limit over the window.
ALTER TABLE ai_gateway_catalog ADD CONSTRAINT ai_gateway_catalog_model_limits_sane CHECK (
    (context_window_tokens IS NULL OR context_window_tokens >= 8192)
    AND (max_output_tokens IS NULL OR max_output_tokens >= 1024)
    AND (context_window_tokens IS NULL OR max_output_tokens IS NULL
         OR max_output_tokens <= context_window_tokens)
);

-- A long price tier must start inside the window: a funded prompt is
-- refused once its bytes can reach the tier, and a tier past the window
-- would mean the reviewed data disagree. Any existing row that breaks this
-- stops the migration by name. (A row with no window yet passes; it cannot
-- route until it has one, and every later write is checked.)
DO $$
DECLARE bad text;
BEGIN
    SELECT string_agg(model_id || ' (tier ' || long_threshold_tokens
                      || ', window ' || context_window_tokens || ')', ', ' ORDER BY model_id)
      INTO bad
      FROM ai_gateway_catalog
     WHERE long_threshold_tokens IS NOT NULL
       AND long_threshold_tokens >= context_window_tokens;
    IF bad IS NOT NULL THEN
        RAISE EXCEPTION 'ai_gateway_catalog rows whose long tier is not inside their window: %', bad;
    END IF;
END $$;

ALTER TABLE ai_gateway_catalog ADD CONSTRAINT ai_gateway_catalog_tier_inside_window CHECK (
    long_threshold_tokens IS NULL OR long_threshold_tokens < context_window_tokens
);

-- A model may be allowed only with both limits. NOT VALID: a row added by
-- hand outside migrations and still missing them does not fail this
-- migration; the route query leaves such a row out, so it cannot run. Every
-- insert and update is checked from now on.
ALTER TABLE ai_gateway_catalog ADD CONSTRAINT ai_gateway_catalog_allowed_needs_limits CHECK (
    NOT allowed OR (context_window_tokens IS NOT NULL AND max_output_tokens IS NOT NULL)
) NOT VALID;
