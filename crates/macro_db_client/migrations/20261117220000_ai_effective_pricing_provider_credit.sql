-- Completes upstream's 20261104221338 (see the note there): the effective
-- provider-credit rate joins the view. New columns go at the end so
-- CREATE OR REPLACE keeps the eleven columns the view already has, in order.
-- The discount applies to it exactly as upstream wrote it (the input factor).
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
    (p.long_price_per_million_cache_write::numeric * f.input)::real AS long_price_per_million_cache_write,
    (p.price_per_provider_credit::numeric * f.input)::real AS price_per_provider_credit
FROM ai_pricing p
LEFT JOIN ai_pricing_discount d ON d.model = p.model
CROSS JOIN LATERAL (
    SELECT
        1 - COALESCE(d.input_discount_percent, 0) / 100 AS input,
        1 - COALESCE(d.output_discount_percent, 0) / 100 AS output
) f;
