-- ai_gateway_catalog: GLM 5.3 and DeepSeek V4 Pro 0813 allowed again, and
-- Gemini 3.8 Flash added through Vercel with its financial rate.
--
-- This mirrors two data changes production already has (applied by hand on
-- 2026-11-27 MT, owner approved), so a database built from migrations has the
-- same picker:
--
-- 1. zai/glm-5.3 and deepseek/deepseek-v4-pro-0813 passed the capability test
--    on 2026-11-19 and were set allowed = false in production on 2026-11-21
--    (a data change, never a migration). The owner allowed them again on
--    2026-11-27; the baseten (US, zero data retention) prices were rechecked
--    the same day and are unchanged. A database built from migrations never
--    lost them, so there this step changes nothing.
-- 2. google/gemini-3.8-flash, served only from vertex (the one zero data
--    retention provider; the direct google endpoint is not). Prices from GET
--    https://ai-gateway.vercel.sh/v1/models/google/gemini-3.8-flash/endpoints,
--    2026-11-28: $0.75 in, $3.75 out, $0.075 cache read, cache write as
--    input. Window 1,000,000, output 65,535, no long tier. Its rate is
--    infra/amalgament/rates/vercel-google-gemini-3-8-flash.json, published in
--    production the same night.
--
-- Idempotent, a no-op in production:
-- - The re-allow touches a row only while it is not allowed, is exactly the
--   tested row (provider, rates, limits, no long tier, fee 0, zero data
--   retention) and was last changed before 2026-11-27. A row disabled again
--   after this release was reviewed keeps that decision.
-- - The Gemini row and its rate insert with ON CONFLICT DO NOTHING: an
--   existing row keeps its operator state (allowed or not), and rate
--   publications are immutable. The rate row is exactly what
--   `ai-billing publish-rate --file` writes for that file, so either order
--   replays instead of conflicting.
-- - The guards stop the migration if the Gemini row exists with other prices
--   or provider, or if any allowed non-Claude gateway model lacks a current
--   rate priced as its catalog row (the check from
--   20261119224700_ai_financial_rate_lineup.sql).
--
-- Undo: SET allowed = false on the rows. A few row writes on the roughly
-- 90-row catalog and an insert into a small append-only table; locks are
-- held for milliseconds.
SET LOCAL lock_timeout = '5s';

UPDATE ai_gateway_catalog AS c
SET allowed = true, updated_at = NOW()
FROM (VALUES
    ('deepseek/deepseek-v4-pro-0813', '{baseten}'::text[], 1.32, 3.96, 0.132, 1.32, 1048600, 1048600),
    ('zai/glm-5.3', '{baseten}'::text[], 1.4, 4.4, 0.14, 1.4, 1000000, 1000000)
) AS v (model_id, providers, prompt, completion, cache_read, cache_write, window_tokens, output_tokens)
WHERE c.gateway = 'vercel' AND c.model_id = v.model_id AND NOT c.allowed
  AND c.updated_at < '2026-11-27T00:00:00Z'
  AND c.provider_slugs = v.providers
  AND c.prompt_usd_per_mtok = v.prompt AND c.completion_usd_per_mtok = v.completion
  AND c.cache_read_usd_per_mtok = v.cache_read AND c.cache_write_usd_per_mtok = v.cache_write
  AND c.context_window_tokens = v.window_tokens AND c.max_output_tokens = v.output_tokens
  AND c.long_threshold_tokens IS NULL AND c.fee_bps = 0 AND c.zdr
  AND c.verified_at IS NOT NULL AND c.verified_by IS NOT NULL;

INSERT INTO ai_gateway_catalog (
    gateway, model_id, display_name, vendor_name,
    prompt_usd_per_mtok, completion_usd_per_mtok, cache_read_usd_per_mtok, cache_write_usd_per_mtok,
    fee_bps, provider_slugs, zdr, source, allowed, verified_at, verified_by,
    context_window_tokens, max_output_tokens)
VALUES (
    'vercel', 'google/gemini-3.8-flash', 'Gemini 3.8 Flash', 'Google',
    0.75, 3.75, 0.075, 0.75,
    0, '{vertex}', true,
    'https://ai-gateway.vercel.sh/v1/models/google/gemini-3.8-flash/endpoints', true,
    '2026-11-28T00:00:00Z', 'review 2026-11-28',
    1000000, 65535)
ON CONFLICT (gateway, model_id) DO NOTHING;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM ai_gateway_catalog
        WHERE gateway = 'vercel' AND model_id = 'google/gemini-3.8-flash'
          AND provider_slugs = '{vertex}'
          AND prompt_usd_per_mtok = 0.75 AND completion_usd_per_mtok = 3.75
          AND cache_read_usd_per_mtok = 0.075 AND cache_write_usd_per_mtok = 0.75
          AND context_window_tokens = 1000000 AND max_output_tokens = 65535
          AND long_threshold_tokens IS NULL AND fee_bps = 0 AND zdr
    ) THEN
        RAISE EXCEPTION 'google/gemini-3.8-flash: expected the reviewed row (vertex, $0.75/$3.75/$0.075/$0.75, window 1000000, output 65535, no long tier, fee 0, zero data retention)';
    END IF;
END $$;

-- infra/amalgament/rates/vercel-google-gemini-3-8-flash.json, as
-- publish-rate writes it (pico-USD per token; no supplier fee).
INSERT INTO ai_financial_rate (version, provider, model, effective_at, valid_until, publication)
VALUES (
    '01a21f86-b65d-7006-bd8f-36ef28bf0650'::uuid, 'vercel', 'google/gemini-3.8-flash',
    '2026-11-28T00:00:00Z', '2027-02-28T00:00:00Z',
    jsonb_build_object(
        'version', '01a21f86-b65d-7006-bd8f-36ef28bf0650',
        'provider', 'vercel',
        'model', 'google/gemini-3.8-flash',
        'effective_at', '2026-11-28T00:00:00Z',
        'valid_until', '2027-02-28T00:00:00Z',
        'rates', jsonb_build_array(750000, 3750000, 75000, 750000, 3750000),
        'provider_rates', jsonb_build_array(750000, 3750000, 75000, 750000, 3750000),
        'supplier_fee_bps', 0,
        'source', 'https://ai-gateway.vercel.sh/v1/models',
        'verified_at', '2026-11-28T00:00:00Z',
        'cache_write_policy', 'ProviderDefault',
        'counter_semantics', 'Disjoint'
    ))
ON CONFLICT DO NOTHING;

-- Guard: every allowed non-Claude gateway model has a current rate priced as
-- its catalog row (as in 20261119224700_ai_financial_rate_lineup.sql).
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
