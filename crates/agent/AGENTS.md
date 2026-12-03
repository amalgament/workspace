# agent

## What it is

Part of AI: the model-agnostic turn runner every AI surface in the product
builds on — agent sessions, document AI, and background AI features all
run a turn through this crate's loop, with a shared model/speed vocabulary
and usage metering.

## Start here

- `src/agent_loop.rs`: `AgentLoop`/`Session` — runs a turn, dispatches tool
  calls, loops until a final response.
- `src/model/`: provider adapters (`anthropic.rs`, `openai.rs`, `gemini.rs`)
  behind `model/router.rs`, plus `predefined_model.rs`/`speed.rs` (the
  product-facing model/speed vocabulary) and `metering.rs` (usage recording
  hook into `ai_usage`).
- `AgentLoop::with_streamed_tool_calls` opts hosts into early tool-call
  announcements and argument deltas; the accumulator persists only final calls.
- `ProviderSupport::constrain_with` (`src/model/metering.rs`): a funded
  attempt's hold, never a refusal for size. A prompt over
  `COUNT_ABOVE_TOKENS` (20,000) by its bytes is counted first
  (`MeteredHttpClient::count_prompt`: Anthropic direct, or Vercel for any
  model; a failed count is no count) and held for `PromptCount::held`: exact
  x 1.02 + 64, an estimate x 1.30 + 4,160, never above the byte bound.
  Uncounted, it is held for the smaller of its bytes and the route's probed
  window (`ModelLimits::held_window`, a passing probe of the model's own),
  else for its bytes; the platform refuses a quote too large for the payer. A profile's `long_tier_threshold` or the route row's
  tier is the backstop: an attempt held at or over it is refused as
  `MeteringError::PastStandardPrice` (turn hint `PastStandardPrice`, which
  makes the next agent_inmem turn compact). Unsupported content (images,
  `mcp_servers`, `service_tier`, `n` > 1, server tools) is still refused,
  logged `funded call refused: metering cannot bound or price it` with a
  fixed `reason`.
  The generation is held for `OUTPUT_HOLD_TOKENS` (8,192), or a thinking
  budget plus 1,024, under the wire `max_tokens`; output past it is charged
  at settlement. An Anthropic attempt that appends to its conversation's
  previous attempt (same user, agent session or entity, model and route;
  same system and tools; previous messages an exact prefix, compared by
  hash without `cache_control`) within 240 s holds min(prompt, that
  attempt's reported cache reads + writes) as cache reads, which
  `TokenRates::ceiling` prices at the cache-read rate (`metering/warm.rs`,
  memory only). Every wire `max_tokens` is clamped to the model's output
  limit before the thinking check. A reported prompt over the route's recorded window logs
  `ai_prompt_over_recorded_window` at error. A gateway answer meaning its
  own balance is spent (402 or `insufficient_funds`), on the count or the
  completion, is `MeteringError::GatewayUnavailable` (hint
  `ProviderUnavailable`: AI briefly unavailable, never too long or no
  credit), logged `ai gateway out of credit` at error; a count refused so
  holds and sends nothing. A gateway answer that none of the route's pinned
  providers serves the model (Vercel's "No available providers match the
  'only' filter") is `MeteringError::GatewayRouteUnserved` (hint
  `ModelUnsupported`: pick another model), logged `ai gateway route has no
  serving provider` at error with the gateway's text, which names the
  providers it does serve; the fix is a migration repinning the row's
  `provider_slugs`.
- `src/model/prompt_count.rs`: `local_prompt_count`, a prompt's count with
  its vendor's published tokenizer for a Vercel model the gateway cannot
  count (DeepSeek V4.1 Flash 1017, Mistral Large 4; files pinned by revision
  and SHA-256 in `tokenizers/`, gzip-compressed, with their license
  notices), or `None` for any other model. `LocalCount::bound` adds 25%,
  per-structure allowances and template framing. The transport counts a
  funded prompt past its byte bound and logs count, bound and billed prompt
  at settlement, at error (`ai_prompt_over_local_count`) when the bill is
  over the bound; the count does not size the hold. GPT-6 (no published
  tokenizer) and MiniMax M3 (license not cleared) have no count.
- `src/prompt_budget.rs`: `AgentLoop::with_prompt_budget` installs a rig
  hook that, before each request of a tool loop, replaces the content of
  the oldest tool results with a stub once the prompt would pass 90% of the
  budget (calibrated on the last response's reported prompt tokens). Call
  ids, names and arguments stay; the request's own prompt and the two
  latest results are never trimmed; the patch is per request.
- `vercel_route_limits` (`src/model/gateway.rs`): a model's reviewed route
  limits (window, long tier) from the installed gateway routes, the row its
  calls are sent on; hosts size a conversation with it.
- `src/turn_failure.rs`: `turn_failure_hint`, the plain reason (too large
  for the model, past a tiered model's standard price, model cannot run it,
  not enough credit) a host shows for
  a failed turn; never an amount. `is_funding_refusal` tells our own
  refusals (any metering or funding refusal, our gateway out of credit
  included) from provider outages: a refusal is never retried.
- `src/turn_analytics.rs`: `TurnRecord` and the process's `TurnObserver`
  (`ai_turn_finished`: model, outcome, a fixed `failure_reason`, steps,
  duration; never text). Records come from agent sessions
  (`agent_session`'s `SessionTurnAnalytics`), not from a turn loop, so every
  runtime is counted once; `TurnFailureReason::from_error` reads a runtime's
  JSON-RPC error. A metering refusal of an unsent attempt is also a
  failed `$ai_generation` (`MeteredHttpClient::prepare` →
  `MeteringContext::observe_refusal`, `$ai_error` = `refusal_kind`).
- `src/model/metering_proxy.rs`: `MeteredModelProxy`, a sandbox's raw
  Anthropic Messages body sent through `MeteredHttpClient` to Vercel AI
  Gateway as one funded run (`FundedRuns::begin`) per request, charged to the
  payer it is given; refused unsent off the gateway allowlist, without an
  activated run, or without credit; an image or document inside a
  `tool_result` (site capture screenshots, a canvas render) is replaced by a
  text note (`omit_tool_result_media`, keeping its `cache_control`) before
  metering, since an image would refuse that call and every later one in the
  conversation; an image anywhere else is still refused; its run closes only after the attempt
  settled, a caller that left mid-stream included. A gateway that does
  not answer headers in 120 s, a stream silent for 120 s, or one running
  past 20 minutes while its caller reads is ended as timed out (504, or an
  SSE `error` event with code `timed_out`), and its run closes. Tests live in
  `metering_http/test/proxy.rs` (they reuse its fakes).
- `src/system_prompt.rs`: `SystemPrompt`, built from named `PromptSection`s
  in a shared, per-session and per-turn part; every model call records each
  section's bytes and hash (`macro.genai.prompt.<section>.*`), plus tool
  schema and history sizes, on rig's `chat_streaming` span whatever the
  content policy (`src/telemetry.rs`).
- `src/stream.rs`: `StreamPart`/`ChatCompletionStream`, the wire shape
  callers consume.
- `src/completion.rs`: one-shot, non-looping completions (no tools).
- `src/tool_result_limit.rs`: `ToolResultLimit` cuts tool results too long for
  the model (in the hook and on replay through `to_rig_messages_limited`) and
  keeps them for the `ReadToolResult` pager tool; opt in with
  `AgentLoop::with_tool_result_limit`.
- `src/structured_output.rs`: prompted JSON generation with offline schema
  preflight and result validation; external schema references are rejected.
- `src/tool_media.rs`: promotes explicit top-level `modelMedia` results to
  bounded native PNG blocks for both tool adapters and history replay; nested
  content stays JSON and remote image URLs are rejected. Keep the public JSON
  envelope in streamed results/history while excluding pixels from model text.

## Scope

- Owns: the turn loop, provider routing/model selection, streaming parts,
  and metering integration.
- Not here: tool definitions and schemas → `ai_toolset`, `ai_tools`; usage
  pricing/billing → `ai_usage`, `ai_billing`.

## Boundaries

- Depends on: `ai_usage` (metering), `ai_toolset` (tool adapter trait),
  `attachment`, `genai_telemetry`, `prompt`, `rig-core`/`rig-agent`.
- Used by: `agent_inmem`, `ai_tools`, and most AI-surface crates that run a
  turn (directly or via `ai_tools`).

## Recipes

- Add a model: `src/model/predefined_model.rs` (enum variant) →
  `src/model/router.rs` (dispatch) → provider adapter in `src/model/` →
  pricing in `ai_usage`.
- Add a stream part / tool-call shape change: `src/stream.rs` → `src/convert.rs`
  (rig message conversion) → `src/accumulator.rs` (accumulation across chunks).

## Checks

- `cargo test -p agent` (`SQLX_OFFLINE` unset).

## Gotchas

- A `Session` lives for one turn. Before its first request it reloads the
  catalog tools the history called or loaded, reading `SearchTools`/`LoadTools`
  results through `ai_toolset::tool_search::tools_loaded_by`; change those
  response types there, not in `ai_tools`.
- Haiku 4.x thinks on a fixed 10,000-token budget, which must stay under
  `max_tokens` (metering refuses it unsent otherwise). `ReasoningEffort::None`
  sends no thinking; `anthropic::fit_thinking_budget` halves a budget that
  does not fit, or drops it under 2,048 output tokens.
- `rig-core`/`rig-agent` are pinned exact versions (not workspace deps);
  bump both together and check `test-utils` feature compatibility.
- `AgentLoop::with_provider_api_key` rekeys only the loop's own model calls
  (native Anthropic/OpenAI); call it after `with_model`. Tools and
  `complete*` still use the deployment's keys.
- `MeteredHttpClient` logs every provider response that means Macro's
  account is suspended or out of credit (`genai_telemetry::provider_account`),
  which pages on-call. A client rekeyed for an agent's own key is built
  `with_agent_api_key()` so its billing failures never do.

## Related

- Rules: `.agents/rules/rust/architecture.md` · Skill: `upgrade-model`

Canvas native image results remain native through tool output and history replay.
Compatible Chat Completions provider requests omit those unsupported tool images
with an explicit explanation; they never stringify encoded pixels into prompts.
Model-request telemetry records native image counts without requiring content
capture; image pixels remain excluded by genai_telemetry.
