# ai_usage

## What it is

Part of billing: a robust log of AI usage with cost computed from model id
and token counts (or audio duration, or provider credits a vendor such as
Tavily bills), feeding `ai_billing`'s admission and ledger decisions, plus a
flexible admin query API.

## Start here

- `src/lib.rs` doc comment: the layering (`domain`/`outbound`/`inbound`)
  and the split between best-effort analytics tracking and the awaited,
  fail-closed `FinancialUsage` capability for billable traffic.
- `src/domain/financial.rs` + `src/domain/financial_service.rs`: immutable
  provider cost evidence and exact customer-money calculation. Financial rate
  publications retain base provider rates and the supplier fee separately;
  the loaded rates used for holds include that fee. `TokenRates::ceiling`
  prices a budget's cache-read tokens (prompt its caller showed is cached)
  at the cache-read rate and the rest of the prompt at the dearest prompt
  rate. `BeginInvocation::worst_case` (journal field `worst_case`, written
  only when it differs from the budget) is what an attempt that may have
  billed unreported is charged.
- `src/domain/tracking.rs`: `UsageTracking` — the always-recorded log, used
  for analytics regardless of billing status.
- `src/domain/counting.rs`: `is_billable_feature`, the
  `NON_BILLABLE_AI_FEATURES` allowlist, and `AiUsageEnforcement`
  (`ENABLE_AI_USAGE_ENFORCEMENT`: `false`, `true`, or `every_feature`, which
  admits and counts every feature, the allowlist included, so a deployment
  runs no AI unpaid; the Amalgament deployment uses it). The one exception is
  `PLATFORM_OVERHEAD_AI_FEATURES` (session names, activity lines, Auto-mode
  routing, and the per-turn Jev routing for SDK documentation, skills and the
  Auto model, owner decision 2026-11-19; the last three reach the decisions
  route through the internal-only `x-internal-decision-feature` header): recorded and priced but never counted under any
  policy, and the agent crate's prepaid transport sends them in a
  `NonFinancial(InternalWork)` scope instead of a funded one. Admission is
  unchanged.
- `src/outbound/pg_usage_repo.rs`, `pg_tracking_repo.rs`,
  `pg_financial_usage_repo.rs`: the Postgres adapters.

## Scope

- Owns: pricing a model invocation and logging usage/cost.
- Not here: plan allowances, credits, and settlement → `ai_billing` (reads
  this crate's financial usage, never recomputes cost itself).

## Boundaries

- Depends on: none notable outside the workspace-hack set.
- Used by: `agent`, `agent_session`, `agent_harness`, `agent_trigger`,
  `ai_billing`, `ai_tools`, `anthropic`, `call`,
  `documents`, `import`, `image_generation`, `memory`, `channel_bots`,
  `agent_inmem`, `dictation`, `task_dedup`, `jev`.

## Recipes

- Price a new model: `src/domain/financial.rs` (rate entry) →
  `src/config.rs` (if a new Doppler-sourced rate) → test in
  `src/config/test.rs`.
- Mark a feature non-billable: `src/domain/counting.rs`'s
  `NON_BILLABLE_AI_FEATURES`. Under `every_feature` it is still admitted and
  counted, so its call site must ask admission before the model call and
  attribute usage to a real user (never `UsageContext::system`).
- Add an `AiFeature`: classify it in `is_billable_feature`, in
  `ai_billing::domain::skipped_work::is_background`, and add it to the
  generated `AiFeature` enums (`apps/web/.../service-cognition`,
  `packages/sdk`).

## Checks

- `cargo test -p ai_usage` (`SQLX_OFFLINE` unset).

## Gotchas

- Under prepaid credit (`requires_prepaid_financial_scope()`), access checks
  may open every model because the metered HTTP client refuses any call
  without an activated, funded `MeteringContext`. An AI path that does not
  use that client (a direct provider SDK call, a worker, a per-use server
  tool) must make its own funding check, as dictation, document AI editing
  and the Anthropic server tools do, or it runs unpaid.
- `UsageRecorder` (analytics) is best-effort and never fails the
  originating call; `FinancialUsage` (billable) is awaited and fail-closed
  — don't conflate the two when adding a new recording path.
- A failed price-index refresh clears its keys; model calls stop until a
  successful refresh restores them. This protects against using stale prices
  during a database outage, but it does not replace per-call financial funding.
- Read prices from the `ai_effective_pricing` view, never `ai_pricing`
  directly: it applies `ai_pricing_discount`, a per-model input and output
  percent off (input's also covers cache, audio and provider-credit rates). Gemini 3.8 Flash
  is discounted to DeepSeek V4.1 Flash's $0.30 / $1.20.
- Recording prices a call with `UsageRepo::get_pricing_for`, which picks
  the model's long tier (`ai_pricing.long_*`) when the call's prompt
  (uncached input plus cache reads plus cache writes) is over
  `long_threshold_tokens`; Claude Haiku 5.5 bills 5x above 100k.
  `set_pricing` refuses a model with a long tier (Haiku 5.5's price changes
  only by migration), so its long rates never fall below its base. The tier is right
  only when a row is one provider call: a model with a long tier must be in
  `agent`'s `ModelSpeed::has_per_call_pricing`, or chat records a whole
  turn's summed usage as one row and overcharges it. OpenAI's
  long-context prices still use separate `:long` price keys chosen in
  `agent`'s per-call metering.
- `openrouter/<OpenRouter id>` usage is priced only from `ai_model_catalog`
  (the highest rate in the model's provider set times `1 + fee_bps / 10000`;
  a missing cache rate bills reads at input and writes at 1.25x input), by
  its full id, matched without case;
  `normalize_model_id` keeps it whole and it never falls back to a bare-name
  `ai_pricing` row. `set_pricing` refuses these ids.
- `vercel/<Vercel id>` usage is priced only from `ai_gateway_catalog`
  (gateway `vercel`, its rates times `1 + fee_bps / 10000`, long tier
  included), by full id without case; never from `ai_pricing` (so no
  `ai_pricing_discount`). `set_pricing` refuses these ids. A usage event's
  `gateway_cost_usd` is logged against our price (error when ours is over 1%
  below), never billed.
- `UsageRecorder::has_price` answers from the process-wide `PriceIndex`
  that every `UsageServiceImpl::new` reads, so one load serves every
  recorder a host builds. Each binary that runs billable AI awaits
  `ai_usage::load_prices(&pool)` at startup (failing startup on error) and
  spawns `ai_usage::run_price_refresh(pool, cancel)` under its tracker; until
  a load succeeds every billable call is refused. Any recorder that does not
  answer, `NoOpUsageRecorder` included, answers false. Tests give a service
  its own index with `with_price_index`.
- `UsageContext::with_agent_api_key` marks usage an agent's own API key paid
  for: it is stored with `agent_api_key_id` and never counted. Set it only
  on calls that actually authenticate with that key.
- `UsageContext::with_agent_session` stores the agent session a call is part
  of in `agent_session_id`. A session's tools get a recorder wrapped in
  `for_agent_session`, which stamps the session on any event that names
  none. A service that keeps the recorder it was built with (image
  generation) gets no stamp and must carry the session in its request.

## Related

- Rules: `.agents/rules/config-and-service-urls.md`
