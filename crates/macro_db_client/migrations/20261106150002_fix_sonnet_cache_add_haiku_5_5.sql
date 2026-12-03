-- Two price corrections, read from https://platform.claude.com/docs/en/about-claude/pricing
-- on 2026-11-04 (Amalgament supplier catalog) and again 2026-11-06.
--
-- 1. Claude Sonnet 5.5 cache reads are 0.05x input ($0.10 per million), not
--    $0.20. The old rate overstated a cached chat message's cost by about
--    $0.135, and every charge built on ai_usage.total with it.
-- 2. Claude Haiku 5.5 had no price row, so its usage recorded a NULL total
--    and was charged as zero. These are the rates for a prompt of at most
--    100k tokens. Above 100k the whole request is billed at 5x, which this
--    flat table cannot express: Haiku 5.5 must not become a default model
--    until no request can cross 100k tokens.
SET LOCAL lock_timeout = '5s';

UPDATE ai_pricing
SET price_per_million_cache_read = 0.10, updated_at = NOW()
WHERE model = 'claude-sonnet-5-5';

INSERT INTO ai_pricing (
    model, price_per_million_in, price_per_million_out,
    price_per_million_cache_read, price_per_million_cache_write
) VALUES ('claude-haiku-5-5', 0.10, 0.50, 0.01, 0.125)
ON CONFLICT (model) DO NOTHING;
