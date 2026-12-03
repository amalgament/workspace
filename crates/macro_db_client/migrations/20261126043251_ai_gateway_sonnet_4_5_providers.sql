-- ai_gateway_catalog: Claude Sonnet 4.5 repinned from anthropic to bedrock
-- and vertexAnthropic.
--
-- Vercel AI Gateway no longer serves anthropic/claude-sonnet-4.5 from
-- Anthropic's own endpoint. Every call pinned to it failed with "No available
-- providers match the 'only' filter: anthropic. Available providers are:
-- bedrock, vertexAnthropic" (proof stack, 2026-11-25).
--
-- Source: GET https://ai-gateway.vercel.sh/v1/models/anthropic/claude-sonnet-4.5/endpoints,
-- fetched 2026-11-25. It lists exactly two endpoints, bedrock and
-- vertexAnthropic, both with has_zdr true and has_no_training true. Both
-- have the same global (no region option) prices as the row and as
-- infra/amalgament/rates/vercel-anthropic-claude-sonnet-4-5.json: $3 in,
-- $15 out, $0.30 cache read, $3.75 cache write. Both have the same long tier
-- from 200,001 prompt tokens: $6, $22.50, $0.60, $7.50, the row's tier over
-- 200,000. Both list context_length 1,000,000 and max_completion_tokens
-- 64,000, the row's limits. The prices are equal, so neither provider is
-- cheaper: bedrock comes first, vertexAnthropic is the fallback inside
-- `only`. The window and price tier are unchanged. Claude Sonnet 4.5 has no
-- window probe, so its hold stays bytes-only.
--
-- Not yet live-tested on either provider. On these providers the gateway's
-- count_tokens answer for this model is an estimate (no Anthropic
-- endpoint), so a large funded prompt is held at the estimate margin.
--
-- Fail closed: the row changes only while it is still exactly as reviewed:
-- pinned to anthropic, every rate, the fee, the long tier, both limits and
-- zero data retention. Anything else stops the migration.
--
-- One row update on the roughly 90-row catalog. The lock is held for
-- milliseconds.
SET LOCAL lock_timeout = '5s';

DO $$
DECLARE changed integer;
BEGIN
    UPDATE ai_gateway_catalog
    SET provider_slugs = '{bedrock,vertexAnthropic}',
        verified_at = '2026-11-25T00:00:00Z',
        verified_by = 'provider repin 2026-11-25 from the gateway endpoints listing',
        updated_at = NOW()
    WHERE gateway = 'vercel' AND model_id = 'anthropic/claude-sonnet-4.5'
      AND provider_slugs = '{anthropic}'
      AND prompt_usd_per_mtok = 3 AND completion_usd_per_mtok = 15
      AND cache_read_usd_per_mtok = 0.3 AND cache_write_usd_per_mtok = 3.75
      AND long_threshold_tokens = 200000
      AND long_prompt_usd_per_mtok = 6 AND long_completion_usd_per_mtok = 22.5
      AND long_cache_read_usd_per_mtok = 0.6 AND long_cache_write_usd_per_mtok = 7.5
      AND fee_bps = 0
      AND context_window_tokens = 1000000 AND max_output_tokens = 64000
      AND zdr;
    GET DIAGNOSTICS changed = ROW_COUNT;
    -- Already repinned (a data-only repin may reach production first): nothing to do.
    IF changed = 0 AND EXISTS (
        SELECT 1 FROM ai_gateway_catalog
        WHERE gateway = 'vercel' AND model_id = 'anthropic/claude-sonnet-4.5'
          AND provider_slugs = '{bedrock,vertexAnthropic}'
    ) THEN
        RETURN;
    END IF;
    IF changed <> 1 THEN
        RAISE EXCEPTION 'anthropic/claude-sonnet-4.5: expected 1 row exactly as reviewed (pinned to anthropic, rates, fee, long tier, limits, zero data retention), changed %', changed;
    END IF;
END $$;
