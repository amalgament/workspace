-- The non-Claude lineup for launch: GPT-5.4 mini hidden, and the reviewed
-- financial rates of the models still allowed published.
--
-- Owner decision 2026-11-19: openai/gpt-5.4-mini is no longer offered; it
-- failed the tool-task test twice. Its row stays (reviewed, not allowed) and
-- its window probe stays, so a later review can allow it again.
--
-- ai_financial_rate: the lineup allowed by
-- 20261119062047_ai_gateway_catalog_model_limits.sql. Rates are
-- normally published by an operator with `ai-billing publish-rate --file`
-- (tooling/ai_billing_cli) from the reviewed files in infra/amalgament/rates;
-- the files for the four models allowed on 2026-11-19 were committed and
-- indexed but never published, so every funded call to them failed closed
-- with "immutable financial rate unavailable".
--
-- Each row is exactly what `publish-rate` writes for its file (same version,
-- dates, source, regimes and pico-USD rates; the stored "rates" are the base
-- rates with the supplier fee added, here zero), so a later
-- `publish-rate --execute` of the same file replays instead of conflicting.
-- The rates equal the catalog's (USD per million tokens x 1,000,000 =
-- pico-USD per token); the guard below checks that.
--
-- Mistral Large 4 was already published in production from its file; it is
-- listed so a database built from migrations has a rate for every model the
-- lineup allows. Where a row exists (same version, or
-- the same provider, model and effective_at), ON CONFLICT DO NOTHING keeps it:
-- rate publications are immutable.
--
-- One row update on the ~90-row catalog and inserts into a small
-- append-only table; locks are held for milliseconds.
SET LOCAL lock_timeout = '5s';

UPDATE ai_gateway_catalog
SET allowed = false, updated_at = NOW()
WHERE gateway = 'vercel' AND model_id = 'openai/gpt-5.4-mini';

-- The lineup is now exactly these five non-Claude rows, each still as the
-- capability test reviewed it (as the check in 20261119062047, less GPT-5.4
-- mini). Any other allowed non-Claude row, or one of these changed or not
-- allowed, stops the migration.
DO $$
DECLARE
    matched integer;
    allowed_rows integer;
BEGIN
    SELECT count(*) INTO matched
      FROM ai_gateway_catalog AS c
      JOIN (VALUES
          ('deepseek/deepseek-v4.1-flash-1017', '{baseten}'::text[], 0.3, 1.2, 0.007, 0.3, 1048576, 262144),
          ('deepseek/deepseek-v4-pro-0813', '{baseten}'::text[], 1.32, 3.96, 0.132, 1.32, 1048600, 1048600),
          ('zai/glm-5.3', '{baseten}'::text[], 1.4, 4.4, 0.14, 1.4, 1000000, 1000000),
          ('minimax/minimax-m3', '{fireworks}'::text[], 0.3, 1.2, 0.06, 0.3, 512000, 512000),
          ('mistral/mistral-large-4', '{mistral}'::text[], 0.7, 2.1, 0.07, 0.7, 1048576, 262144)
      ) AS v (model_id, providers, prompt, completion, cache_read, cache_write,
              window_tokens, output_tokens)
        ON c.gateway = 'vercel' AND c.model_id = v.model_id
     WHERE c.allowed
       AND c.provider_slugs = v.providers
       AND c.prompt_usd_per_mtok = v.prompt AND c.completion_usd_per_mtok = v.completion
       AND c.cache_read_usd_per_mtok = v.cache_read AND c.cache_write_usd_per_mtok = v.cache_write
       AND c.fee_bps = 0
       AND c.context_window_tokens = v.window_tokens AND c.max_output_tokens = v.output_tokens
       AND c.long_threshold_tokens IS NULL AND c.long_prompt_usd_per_mtok IS NULL
       AND c.long_completion_usd_per_mtok IS NULL AND c.long_cache_read_usd_per_mtok IS NULL
       AND c.long_cache_write_usd_per_mtok IS NULL
       AND c.zdr;
    SELECT count(*) INTO allowed_rows
      FROM ai_gateway_catalog
     WHERE gateway = 'vercel' AND allowed AND model_id NOT LIKE 'anthropic/%';
    IF matched <> 5 OR allowed_rows <> 5 THEN
        RAISE EXCEPTION 'non-Claude lineup: expected 5 allowed rows exactly as tested (provider, rates, fee, limits, no long tier, zero data retention), found % matching of % allowed', matched, allowed_rows;
    END IF;
END $$;

INSERT INTO ai_financial_rate (version, provider, model, effective_at, valid_until, publication)
SELECT v.version, 'vercel', v.model, t.effective_at, t.valid_until,
       jsonb_build_object(
           'version', v.version,
           'provider', 'vercel',
           'model', v.model,
           'effective_at', v.effective_at_text,
           'valid_until', v.valid_until_text,
           'rates', jsonb_build_array(v.input, v.output, v.cache_read, v.cache_write, v.reasoning),
           'provider_rates', jsonb_build_array(v.input, v.output, v.cache_read, v.cache_write, v.reasoning),
           'supplier_fee_bps', 0,
           'source', v.source,
           'verified_at', v.effective_at_text,
           'cache_write_policy', 'ProviderDefault',
           'counter_semantics', 'Disjoint'
       )
FROM (VALUES
    -- infra/amalgament/rates/vercel-deepseek-deepseek-v4-1-flash-1017.json
    ('01a1f4b6-b4a5-7dd9-90a6-c38056c541f0'::uuid, 'deepseek/deepseek-v4.1-flash-1017',
     '2026-11-19T00:00:00Z', '2027-02-19T00:00:00Z',
     'https://ai-gateway.vercel.sh/v1/models/deepseek/deepseek-v4.1-flash-1017/endpoints',
     300000::bigint, 1200000::bigint, 7000::bigint, 300000::bigint, 1200000::bigint),
    -- infra/amalgament/rates/vercel-deepseek-deepseek-v4-pro-0813.json
    ('01a1f4b6-b4a5-7667-abdf-2d443189e3dd'::uuid, 'deepseek/deepseek-v4-pro-0813',
     '2026-11-19T00:00:00Z', '2027-02-19T00:00:00Z',
     'https://ai-gateway.vercel.sh/v1/models/deepseek/deepseek-v4-pro-0813/endpoints',
     1320000, 3960000, 132000, 1320000, 3960000),
    -- infra/amalgament/rates/vercel-zai-glm-5-3.json
    ('01a1f4b6-b4a5-7d9a-9197-e8defb5e41d9'::uuid, 'zai/glm-5.3',
     '2026-11-19T00:00:00Z', '2027-02-19T00:00:00Z',
     'https://ai-gateway.vercel.sh/v1/models/zai/glm-5.3/endpoints',
     1400000, 4400000, 140000, 1400000, 4400000),
    -- infra/amalgament/rates/vercel-minimax-minimax-m3.json
    ('01a1f4b6-b4a6-748f-9a66-601e19f6a1bb'::uuid, 'minimax/minimax-m3',
     '2026-11-19T00:00:00Z', '2027-02-19T00:00:00Z',
     'https://ai-gateway.vercel.sh/v1/models/minimax/minimax-m3/endpoints',
     300000, 1200000, 60000, 300000, 1200000),
    -- infra/amalgament/rates/vercel-mistral-mistral-large-4.json (in production already)
    ('01a1dbd6-4810-745f-8a53-8e9d95f17650'::uuid, 'mistral/mistral-large-4',
     '2026-11-14T00:00:00Z', '2027-02-14T00:00:00Z',
     'https://ai-gateway.vercel.sh/v1/models',
     700000, 2100000, 70000, 700000, 2100000)
) AS v (version, model, effective_at_text, valid_until_text, source,
        input, output, cache_read, cache_write, reasoning)
CROSS JOIN LATERAL (
    SELECT v.effective_at_text::timestamptz AS effective_at,
           v.valid_until_text::timestamptz AS valid_until
) AS t
ON CONFLICT DO NOTHING;

-- Guard: every allowed non-Claude gateway model has a current rate, priced
-- as its catalog row. "Current" is what FinancialRateResolver::resolve picks:
-- the latest publication with effective_at <= now, and now before its
-- valid_until. Its base rates must equal the catalog's (USD per million
-- tokens x 1,000,000) and its fee the catalog's fee_bps. A model allowed
-- without one fails every funded call, so the migration stops and names it.
-- Claude rows are left to the operator's publication (not checked here).
DO $$
DECLARE bad text;
BEGIN
    SELECT string_agg(c.model_id || ' (' || COALESCE(
               CASE
                   WHEN r.publication IS NULL THEN 'no rate'
                   WHEN r.valid_until <= now() THEN 'rate expired ' || r.valid_until
                   ELSE 'rate differs from the catalog'
               END, '?') || ')', ', ' ORDER BY c.model_id)
      INTO bad
      FROM ai_gateway_catalog AS c
      LEFT JOIN LATERAL (
          -- As RateData::decode: absent provider_rates means the stored rates.
          SELECT f.publication, f.valid_until,
                 COALESCE(f.publication -> 'provider_rates', f.publication -> 'rates') AS base_rates
            FROM ai_financial_rate AS f
           WHERE f.provider = c.gateway AND f.model = c.model_id AND f.effective_at <= now()
           ORDER BY f.effective_at DESC
           LIMIT 1
      ) AS r ON true
     WHERE c.allowed
       AND c.model_id NOT LIKE 'anthropic/%'
       AND (r.publication IS NULL
            OR r.valid_until <= now()
            OR (r.base_rates ->> 0)::numeric <> c.prompt_usd_per_mtok * 1000000
            OR (r.base_rates ->> 1)::numeric <> c.completion_usd_per_mtok * 1000000
            OR (r.base_rates ->> 2)::numeric <> c.cache_read_usd_per_mtok * 1000000
            OR (r.base_rates ->> 3)::numeric <> c.cache_write_usd_per_mtok * 1000000
            OR COALESCE((r.publication ->> 'supplier_fee_bps')::integer, 0) <> c.fee_bps
            OR (r.base_rates ->> 0) IS NULL OR (r.base_rates ->> 3) IS NULL
            OR c.long_threshold_tokens IS NOT NULL);
    IF bad IS NOT NULL THEN
        RAISE EXCEPTION 'allowed gateway models without a current financial rate matching the catalog: %', bad;
    END IF;
END $$;
