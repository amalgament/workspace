# ai_billing

## What it is

Part of billing: meters and charges for AI usage across the product — plan
allowances, prepaid credits, and post-paid overage for AI usage, priced at
provider cost (plus markup for overage).

## Start here

- `src/lib.rs` doc comment: the pricing model (free/premium/max allowances,
  overage markup) and the cost-cents vs. customer-cents unit split — read
  before touching any number.
- `src/domain/pricing.rs` + `src/config.rs`: `AiPricing`, built once at
  startup from mandatory Doppler values.
- `src/domain/admission.rs`: `AiAdmissionService` — the pre-call gate
  (`ai_trigger`, etc. depend on this).
- `src/domain/platform_credits.rs`: `PlatformCreditsAdmission`, which lets a
  linked platform organization's credits (asked through the authentication
  service, `outbound/http_platform_credits.rs`) decide counted work of linked
  users, refusing when it cannot be asked or when every-feature mode finds no
  platform link. Composed by
  `composition::pg_admission_service(.., Some(client))` or
  `composition::with_platform_credits`.
  Every-feature mode refuses AI in hosts with no platform client.
- `src/domain/skipped_work.rs`: `SkippedWorkAdmission`, composed by
  `with_platform_credits` in front of platform credits. A refusal of
  background work (`is_background`) is remembered per user for 60 s so a
  burst asks the platform once, and every refused background item and
  dictation is counted in `ai_skipped_work` (`outbound/pg_skipped_work_log.rs`).
  `inbound/skipped_work.rs` serves `GET /ai/skipped` (mounted by
  `agent_harness_service` cognition): the viewer's own counts plus their
  team's for `TEAM_SHARED_SKIPS`, and whether the organization can pay now.
- `src/domain/ledger.rs` + `src/domain/sweep.rs`: the credit/overage ledger
  and the settlement sweep.
- `src/outbound/stripe_gateway.rs`: the only place Stripe is called.
- `src/outbound/pg_platform_funding.rs`: persisted platform holds, explicit
  run closure, proof-based release of never-admitted attempts, and idempotent
  settlement from immutable provider evidence. `AttemptCharge` gives every
  journal state a terminal charge (measured, zero, or the reserved maximum;
  pending waits an hour, then is charged nothing and written off in
  `ai_platform_attempt_write_off` as our loss), and each settled hold records
  its share of the charge. It reads its own state on the connection it locks.
  Finalizing every attempt trims its platform hold to the line its
  settlement will charge (measured usage, zero for a provider error with no
  usage, its worst case (`BeginInvocation::worst_case`: byte bound and wire
  output limit at the dearest rates) when it may have billed unreported or
  its usage cannot be measured; settlement charges that same worst case), so the
  platform never counts it as in flight and a long turn holds what it used
  (best effort; `trimmed_minor` records it and only falls). Usage over the
  hold logs `ai_hold_overrun` at info before the trim, and a platform's
  refusal to raise the hold is quiet.
  Every AI attempt hold asks for `allowShortfall: true`: a platform that
  supports it holds the whole quote while it fits available credit plus the
  organization's negative cap (and available is over its floor), else
  refuses as no credit; it never holds less than the quote. Settlement sends
  the measured usage and the platform charges up to its room. An older
  platform ignores the flag and holds the quote against available credit.
  Sandbox and research holds never send it.
  A platform `unbilled` answer (listed staff) runs only after the staff check
  confirms the person, holding the attempt's maximum against the staff daily
  cap in `amalgament_staff_cost_day` in the same transaction as the attempt
  record; such attempts never call the platform to arm, settle or release.
  The harness runs the bounded recovery scan when its bridge client exists;
  hosts must close completed runs before enabling financial traffic.
- `src/outbound/prepaid_run.rs`: `PrepaidRun`, the `agent::FundedRuns`
  adapter hosts give background AI so each provider attempt is funded and
  each run closed. No funded prompt is refused for its size (owner decision
  2026-11-21): a prompt over 20,000 tokens by its bytes is counted on
  Vercel's `count_tokens` (or Anthropic's, direct) and held for its count
  with a margin (`agent::PromptCount`): a listed Vercel Claude profile
  (`counted_on_gateway`) whose answer says `estimated: false` at x 1.02 + 64,
  anything else as an estimate at x 1.30 + 4,160 (the larger of the gateway
  and a local count when the host has one); never above the byte bound.
  Uncounted, it is held for the smaller of its bytes and the route's probed
  window when the model passed its own window probe, else for its bytes
  (never a fixed cap, so never under-held). `max_tokens` is
  clamped to the model's output limit. `VERCEL_LONG_TIERS` is the tier
  guard: it mirrors every `ai_gateway_catalog` long tier (a test compares it
  with the seed plus `OPERATOR_TIERS`, the GPT-6 rows set by operator SQL),
  and an attempt held at or over its model's tier, or the route row's own
  `long_threshold_tokens`, is refused (`MeteringError::PastStandardPrice`),
  because an attempt settles at one base rate; add a catalog tier there
  first. `funded_prompt_ceiling` is the largest count under that tier, what
  compaction keeps a tiered model under; `None` for a model with one price.
- A platform payment-required answer to a hold is
  `FinancialError::InsufficientCredit` (no credit),
  `FinancialError::SpendLimitReached` when its body's code is
  `ai_limit_reached` (no room under the monthly spending limit), or
  `FinancialError::Busy` for `ai_busy` (an organization that never bought
  credit has two calls in flight; retry shortly); a session
  tells the person each in plain words. Other platform refusals are
  `FundingDenied`.
- `src/domain/sandbox_time.rs` + `src/outbound/pg_sandbox_funding.rs`:
  sandbox machine time on the same platform credit bill as AI. A stretch
  (`sandbox_time_stretch`) is one platform message; each slice
  (`sandbox_time_slice`) is an attempt of it, reserved, armed and settled
  through the same authentication service calls, named `sandbox/time` (not a
  standard model, so priced as premium AI). Settlement charges the billed
  minutes the armed slices cover, in order, never more; unarmed slices are
  released; listed staff are held against their daily cap and charged
  nothing, as their AI is. Advisory lock class 8403. The slice's token bound
  is 1 (`SANDBOX_TIME_TOKENS`). Each armed slice is trimmed at once to its
  own line (its whole cost, as `sandbox/time`): the platform quotes every
  reserve as a standard message (about 5 credits for a 10-minute slice
  worth well under 1) and a trim prices it at its premium cost floor, and a
  trimmed hold no longer counts among an uncapped organization's two calls
  in flight, so a running sandbox never leaves its AI refused busy. Best
  effort: an untrimmed slice holds its quote until settled. A reserve
  refused `ai_busy` is unavailable (retried while held time is left), never
  out of credit.
- `src/domain/research.rs` + `src/outbound/pg_research_funding.rs`:
  research data (treg) on the same platform credit bill, at cost (owner
  decision 2026-11-20). A run (`research_run`) is one or more platform
  messages (`research_message`, rolled over at `MAX_MESSAGE_ATTEMPTS`); a
  batch of data calls (`research_batch`) is one attempt, held at its worst
  case under the team's advisory lock (class 8404) after the run and daily
  limits are checked, armed, trimmed to what treg reported, and settled
  once per message under the `research/treg` model, which the
  authentication service and the platform price at cost only when every
  attempt is research. Each call bills at least $0.001. A batch whose calls
  may have reached treg unreported is charged its worst case; one proven
  unsent, or never armed, is released. Listed staff are held against their
  daily cap and charged nothing.
- `src/domain/invite_reward.rs`: the invite/referral reward — $10 prepaid
  credit for a paid user's payer, or +$10 monthly free allowance (capped at
  +$50, table `ai_free_allowance_bonus`) for a free user.

## Scope

- Owns: pricing, admission (can this call happen), and settling charges.
- Not here: per-call token/cost tracking → `ai_usage` (this crate reads it
  via `pg_usage_reader.rs`, never recomputes it).

## Boundaries

- Depends on: `ai_usage` (usage reader port), `authentication_service_client`
  (settlement and platform credit checks).
- Used by: `agent_harness_service`, `document_cognition_service`,
  `agent_trigger_service`, `document_storage_service`,
  `authentication_service`, `mcp_service`, `scheduled_action`, `ai_tools`,
  `agent_session`, `agent_trigger`, `agent_inmem`, `channel_bots`, `memory`,
  `documents`, `anthropic`, `import`.

## Recipes

- Change a pricing number: Doppler (never hardcode) → `src/config.rs` →
  `src/domain/pricing.rs`.
- Add an admission check: `src/domain/admission.rs` → `src/inbound/admission.rs`.
- Grant a user credit (operator refund): `tooling/ai_billing_cli` →
  `src/domain/credit_grant.rs` → `src/outbound/pg_credit_grant_repo.rs`.

## Checks

- `cargo test -p ai_billing` (`SQLX_OFFLINE` unset).

## Gotchas

- Usage is cost cents; credits/charges/caps/packs are customer cents — only
  `AiPricing`'s conversions cross that boundary; never multiply/compare the
  two directly.
- `ai_credit_reload` holds both card-on-file charges: `kind = 'automatic'`
  reloads and `kind = 'purchase'` one-time buys (with `purchased_by`). Both
  count against the payer's monthly limit; automatic retries, orphan sweeps,
  and auto-reload suspension must stay scoped to `automatic`.
- A voided purchase is `failed` with `stripe_invoice_id` cleared, so limit,
  retry, and sweep queries (which count failed rows only with an invoice)
  ignore it without a separate status.

## Related

- Rules: `.agents/rules/config-and-service-urls.md`
