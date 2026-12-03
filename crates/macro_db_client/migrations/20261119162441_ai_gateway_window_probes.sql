-- ai_gateway_window_probes: the reviewed record of which models were shown,
-- on which provider slug, to REFUSE a prompt just over their recorded context
-- window. Enforcement is per model, not per provider: on bedrock one model
-- answered over its window while four others refused. A funded prompt that
-- cannot be counted may be held for the window (rather than refused past its
-- bytes) only when the row's own model has a passing probe here on every slug
-- the row pins, at the row's current window, and only at the window this
-- table proves: the provider's real limit or more. No record, a failed
-- record, or a row whose window changed since its probe means bytes-only: the
-- hold is the prompt's byte bound and a prompt over the window is refused.
--
-- The window a row is held for (computed with the route, never stored):
--   - where the provider's 400 stated its limit: GREATEST(row window, stated);
--   - otherwise ceil(1.03 x row window): a refusal of a prompt 3% over the
--     window proves only that the real limit is under 1.03 x the window.
--
-- New table, no existing rows touched; the lock is on an empty table. Rows
-- are standalone reviewed data with no foreign keys: a probe outlives a
-- catalog row's removal and is matched again only by the same model id.
SET LOCAL lock_timeout = '5s';

CREATE TABLE ai_gateway_window_probes (
    gateway TEXT NOT NULL CHECK (gateway IN ('vercel')),
    -- The model the probe sent, as ai_gateway_catalog.model_id.
    model_id TEXT NOT NULL CHECK (model_id ~ '^[^/[:space:]]+/[^[:space:]]+$'),
    -- The provider the probe pinned (order and only), matched exactly against
    -- each slug of the model's provider_slugs.
    provider_slug TEXT NOT NULL CHECK (provider_slug <> ''),
    -- The model's recorded window when it was probed.
    probed_window_tokens BIGINT NOT NULL CHECK (probed_window_tokens >= 8192),
    -- The limit the provider's refusal stated, in tokens; NULL when the
    -- refusal named none.
    stated_limit_tokens BIGINT CHECK (stated_limit_tokens > 0),
    -- Refused over the window (true); answered over it, or inconclusive (false).
    passed BOOLEAN NOT NULL,
    probed_on DATE NOT NULL,
    evidence TEXT NOT NULL CHECK (evidence <> ''),
    PRIMARY KEY (gateway, model_id, provider_slug)
);

-- Live probes of 2026-11-19 (macro-sync/vercel-window-probe.py, by family
-- then by --pairs, then with the capability test): each sent the model a
-- prompt of 1.03 x its recorded window through Vercel AI Gateway, the slug
-- pinned, zero data retention.
-- Recorded as failed: gemini-3.5-flash on vertex and llama-4-maverick on
-- bedrock answered over the window (billed 1,030,005 over 1,000,000 and
-- 131,880 over 128,000); gpt-5.1-codex-mini on azure returned a generic 400,
-- not a length refusal, so it proves nothing (inconclusive).
INSERT INTO ai_gateway_window_probes (
    gateway, model_id, provider_slug, probed_window_tokens, stated_limit_tokens,
    passed, probed_on, evidence
) VALUES
    ('vercel', 'openai/gpt-4o-mini', 'openai', 128000, NULL, true, '2026-11-19',
     'HTTP 400: input exceeds the context window (no limit stated)'),
    ('vercel', 'amazon/nova-micro', 'bedrock', 128000, NULL, true, '2026-11-19',
     'HTTP 400: Input Tokens Exceeded (no limit stated)'),
    ('vercel', 'mistral/ministral-3b', 'mistral', 131072, 131072, true, '2026-11-19',
     'HTTP 400: Prompt 135012 > 131072 maximum context length'),
    ('vercel', 'alibaba/qwen3-coder-30b-a3b', 'bedrock', 262144, 262144, true, '2026-11-19',
     'HTTP 400: maximum context length is 262144 tokens'),
    ('vercel', 'spacexai/grok-build-0.1', 'xai', 256000, 256000, true, '2026-11-19',
     'HTTP 400: prompt too long (263871 tokens > 256000 tokens)'),
    ('vercel', 'nvidia/nemotron-nano-12b-v2-vl', 'bedrock', 131072, 131072, true, '2026-11-19',
     'HTTP 400: maximum context length is 131072 tokens'),
    ('vercel', 'moonshotai/kimi-k2.7-code', 'moonshotai', 256000, 262144, true, '2026-11-19',
     'HTTP 400: exceeded model token limit: 262144 (requested: 263697)'),
    ('vercel', 'fireworks/ember-1', 'fireworks', 1048576, 1048575, true, '2026-11-19',
     'HTTP 400: prompt is too long: 1080075, model maximum context length: 1048575'),
    ('vercel', 'paperinstruments/ultramarine-1-flash', 'fireworks', 1048576, 1048573, true, '2026-11-19',
     'HTTP 400: prompt is too long: 1080050, model maximum context length: 1048573'),
    ('vercel', 'meta/muse-glimmer-30b', 'togetherai', 131072, 131072, true, '2026-11-19',
     'HTTP 400: maximum context length is 131072 tokens'),
    ('vercel', 'alibaba/qwen3.5-flash', 'alibaba', 1000000, 995904, true, '2026-11-19',
     'HTTP 400: Range of input length should be [1, 995904]'),
    ('vercel', 'openai/gpt-oss-safeguard-120b', 'bedrock', 128000, 131072, true, '2026-11-19',
     'HTTP 400: Input length (131912) exceeds model''s maximum context length (131072)'),
    ('vercel', 'openai/gpt-5.4-mini', 'openai', 400000, NULL, true, '2026-11-19',
     'HTTP 400: input exceeds the context window (no limit stated)'),
    ('vercel', 'alibaba/qwen3-coder-next', 'bedrock', 256000, 262144, true, '2026-11-19',
     'HTTP 400: maximum context length is 262144 tokens'),
    ('vercel', 'google/gemini-3.5-flash', 'vertex', 1000000, NULL, false, '2026-11-19',
     'HTTP 200: answered, billed 1030005 input tokens over a 1000000 window'),
    ('vercel', 'meta/llama-4-maverick', 'bedrock', 128000, NULL, false, '2026-11-19',
     'HTTP 200: answered, billed 131880 input tokens over a 128000 window'),
    ('vercel', 'openai/gpt-5.1-codex-mini', 'azure', 400000, NULL, false, '2026-11-19',
     'Inconclusive: HTTP 400 with the generic "There was an issue with your request", not a length refusal');
