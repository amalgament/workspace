-- Add vendor credit billing (e.g. Tavily search/extract credits) alongside
-- token and audio billing; deployed writers can continue omitting every new
-- column.
ALTER TABLE ai_pricing
    ADD COLUMN price_per_provider_credit REAL
        CHECK (price_per_provider_credit >= 0 AND price_per_provider_credit < 'Infinity'::real);

ALTER TABLE ai_usage
    ADD COLUMN provider_credits BIGINT CHECK (provider_credits >= 0),
    ADD COLUMN price_per_provider_credit REAL
        CHECK (price_per_provider_credit >= 0 AND price_per_provider_credit < 'Infinity'::real);

-- The input discount covers credit rates, as it does cache and audio rates.
-- Amalgament: upstream replaced the ai_effective_pricing view here, adding
-- price_per_provider_credit as its seventh column. Our migration
-- 20261107150552 (already applied in production) replaces the same view with
-- different columns from the seventh on, and Postgres cannot rename a view's
-- columns in place, so the two cannot both run. The view is left alone here;
-- 20261117220000_ai_effective_pricing_provider_credit.sql adds upstream's
-- column after ours. This file was never applied to an Amalgament database.

-- https://tavily.com/pricing — $0.008 per pay-as-you-go credit.
-- Preserve any rate already configured by an administrator.
INSERT INTO ai_pricing (model, price_per_million_in, price_per_million_out, price_per_provider_credit)
VALUES ('tavily', 0, 0, 0.008)
ON CONFLICT (model) DO NOTHING;
