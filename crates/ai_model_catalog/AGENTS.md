# ai_model_catalog

## What it is

Part of AI billing: OpenRouter's model catalog in MacroDB
(`ai_model_catalog`), priced so a charge never comes in under cost, and the
fail-closed routes (provider set, zdr) the model router may send.

## How it works

A daily refresh reads `GET /models` and each tool-capable model's
`GET /models/{id}/endpoints` (public, no key). `provider_set` picks the
endpoints a request may use: only Anthropic for Claude; otherwise
full-precision hosts on the standard service tier (low precision, `flex` or
`priority` only if nothing else is offered; labelled full precision ahead of
unlabelled), cheapest first, the vendor's own endpoint on a tie. The set is
one provider (`MAX_PROVIDERS`): with `allow_fallbacks: false` only the first
in `order` serves, so a larger set priced at its highest rate would
overcharge. The model is priced at that provider's rates and requests are
pinned to it. Stored providers are endpoint tags (`deepinfra/fp8`), never
bare slugs, which would match every variant. `fee_bps` (550 by default,
OpenRouter's credit fee) goes on top. `ai_usage` prices `openrouter/<id>`
usage from these rows. The refresh never allows a model. It clears an
allowance when the model moves to a dearer tier, gains an unbilled charge, or
leaves the list.

`ai_gateway_catalog` is the hand-kept counterpart for Vercel AI Gateway: the
reviewed allowlist (allowed rows need zdr, providers, a reviewer and both
size limits) and every rate per model (no default or fallback rate; fee_bps
0). `context_window_tokens` and `max_output_tokens` are the pinned
provider's limits, reviewed by migration and never fetched at runtime: a
funded call whose prompt was not counted is held for its bytes, and its
`max_tokens` is clamped to its output limit. Rows pin one provider, except
Claude Sonnet 4.5, which Vercel no longer serves from Anthropic: bedrock then
vertexAnthropic, equal prices (migration `20261126043251`).
`pg_gateway_catalog/gateway_zdr_providers.json` records, per allowed model,
the providers the gateway listed with zero data retention; a test fails when
an allowed row pins a provider or model it does not list, so re-record it
from `GET /v1/models/<id>/endpoints` with any repin.
`ai_gateway_window_probes` records, per (model, provider slug), a live probe
that sent the model a prompt just over its window; a route carries
`RouteLimits::held_window_tokens` only when its own model passed on every
slug it pins at its current window (the larger of the window and a stated
provider limit, else 1.03 x the window), and an uncounted prompt is then
held for the smaller of its bytes and that window. No passing record means
the bytes are held; it no longer refuses anything. Another model's probe on the
same slug never counts. The non-Claude lineup is short (owner decision
2026-11-19): a model is allowed only after it passes the model capability
test (one production chat turn with tools), on a US-hosted slug with zero
data retention, never its lab's own endpoint; candidates are added not
allowed and unreviewed until then. The lineup that passed (2026-11-19):
DeepSeek V4.1 Flash 1017, DeepSeek V4 Pro 0813 and GLM 5.3 on baseten,
MiniMax M3 on fireworks, Mistral Large 4 on mistral, and GPT-5.4 mini on
openai (the one route with its own window probe), hidden for launch after
failing the tool-task test twice (owner decision, migration
`20261119224700`). That migration also
publishes the lineup's financial rates and stops if an allowed non-Claude
row lacks a current rate matching its catalog prices. `PgGatewayCatalogRepo`
serves its allowed rows with both limits and the long tier's threshold as
routes keyed `vercel/<id>` (`Route::limits`), and `allowed_models` lists the same rows for the model
picker with
their `display_name` and `vendor_name`, Anthropic first; nothing refreshes
it. `CachedModelRoutes` reads either through `RouteRepo`.

## Start here

- `src/domain/pricing.rs`: exact rates (picodollars per token), the
  highest-rate and long-tier rules, a standard message's cost, tiers.
- `src/domain/service.rs`: `plan_row` (what a refresh keeps), `refresh`,
  `run_refresh_loop`, `CachedModelRoutes`.
- `src/outbound/openrouter.rs`: which pricing keys are billed, ignored or
  unbilled.

## Scope

- Owns: the `ai_model_catalog` table, its refresh and the allowed set.
- Not here: pricing a recorded call → `crates/ai_usage`; routing a request
  to OpenRouter → `crates/agent`.

## Boundaries

- Depends on: OpenRouter's public API, MacroDB.
- Used by: the composition root that builds the model router
  (`CachedModelRoutes` and the refresh loop); `ai_usage` reads the table
  directly by SQL.

## Recipes

- Add a Vercel model: insert an `ai_gateway_catalog` row with every rate,
  its served provider in `provider_slugs`, `zdr` true, its
  `context_window_tokens` and `max_output_tokens` (that provider's
  `context_length` and `max_completion_tokens` from
  `GET https://ai-gateway.vercel.sh/v1/models/<id>/endpoints`), then
  `allowed`, `verified_at` and `verified_by` together; publish its
  `infra/amalgament/rates/vercel-*.json` for funded runs. A long price tier
  also goes in `ai_billing`'s `VERCEL_LONG_TIERS` (the tier guard). To hold
  an uncounted prompt at a provider limit above the recorded window, probe
  it (`vercel-window-probe.py --models <id>` or `--unprobed`) and add its
  record by migration.
- Allow a model after review (operator SQL; the table refuses it without
  every field): review its `provider_slugs`, then set `data_policy_ok`,
  `cache_mode`, `zdr`, `verified_at`, `verified_by`,
  `reviewed_message_cost_usd = message_cost_usd` and `allowed` together.
- BYOK route: set that model's `fee_bps` to 0; refreshes keep it.

## Checks

- `cargo test -p ai_model_catalog` (`SQLX_OFFLINE` unset; local MacroDB).

## Gotchas

- Route ids are `openrouter/<OpenRouter id>`, exactly as usage must record
  them, with no `:long` or `:fast` suffix. Each openrouter/ call must be its
  own usage row, or its long tier overcharges a summed turn.
- An unreadable rate (`-1`, an exponent) skips the model instead of pricing
  it low. Any other nonzero priced key (`request`, `image`, ...) lands in
  `unbilled_charges`, and the table then refuses `allowed`. `web_search` and
  1-hour cache writes are ignored because our requests never use them; a route
  that does use them must bill them first.
- A list under half the stored listed models unlists nothing.
- A row not refreshed for two days (`MAX_PRICE_AGE`) leaves the allowed set,
  so a model whose endpoints keep failing to read stops running at a stale
  price. A model with no tool endpoint left is unlisted.
- A measured message cost sets the tier, but an estimate over 1.25x the
  reviewed one clears the allowance, as does any provider outside the
  reviewed set.
- `ai_usage` bills a missing cache rate at input for reads and 1.25x input
  for writes, so an allowed model is never unpriced; the estimate matches.
- A request must send the route's providers as `provider.order` and
  `provider.only` with `allow_fallbacks: false`, or OpenRouter may serve it
  from an unpriced host.
