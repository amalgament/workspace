# agent_inmem

## What it is

Part of agent sessions: the lightweight alternative to `agent_harness`'s
sandboxed containers — serves the agent side of ACP in-process, running
the same agentic loop behind the same ACP contract, so a session starts in
milliseconds instead of waiting on container provisioning.

## Start here

- `src/rig_engine.rs`: `RigTurnEngine` — the production composition root,
  runs one turn over `agent::AgentLoop` and the Macro toolset.
- `src/domain/engine.rs`: `TurnEngine` port — the seam `rig_engine` fills.
- `src/outbound/manager.rs`: `InMemAgentManager` — provisions per-session
  agent tasks, implements the container-manager port the harness expects.
  `teardown` drops a session's conversation, agent task and token; the
  harness calls it on delete and when it releases an idle session, and the
  next `attach` rebuilds the conversation from the log (`rebuilt_state`).
  `rebuilds_identically` gates the idle release: the rebuilt model context
  (history without reasoning parts and with adjacent text merged, as
  `agent::to_rig_messages` builds it; model, effort, speed, identity,
  instructions) must equal the live one, with no summary in flight, failed, or
  image descriptions cached, since none of that is in the log. Cards the
  session presents on a turn's behalf (code-mode views and reviews) never
  reached the agent, so replay skips them: those marked
  `_meta.macro.presented`, and older ones by their shape
  (`agent_session::domain::model::is_presented`). A replay change that drifts
  from the live history stops sessions from releasing; the manager tests with
  MCP calls and a failed turn guard it.
- `src/domain/tool_stream.rs`: throttled, bounded argument previews for pending
  calls; replay ignores previews and retains only calls that began execution.
- `src/domain/session.rs` / `src/domain/replay.rs`: in-process session state
  and log replay on reconnect.
- `src/domain/admission.rs` + `src/outbound/approval_gate.rs`: usage/plan
  admission and tool-approval gating for in-memory sessions. Turns admit and
  meter as the session's feature (`AgentState::feature`, from
  `SessionFacts::billing` via `session_feature`): `AgentSession`, or
  `NonBillableAgentSession` when the opener set `SessionBilling::NonBillable`.
  Every usage row a turn records carries the session id
  (`ai_usage.agent_session_id`); its tools record through
  `ai_usage::for_agent_session`.
- `src/rig_engine.rs` `GatedToolSet`: every MCP tool of a server other than
  `macro_internal` (connected apps, custom servers, previews) is first put to
  `NativeToolGate::refuse_remote_mcp`; the harness's gate refuses it in every
  scoped session (suggestion generations and runs that send nothing), since
  the egress proxy that carries it knows no scope. The internal server is
  told by the server a tool was registered under
  (`RemoteMcpToolSet::server_of`), never by the name's server segment, which
  a custom server's name can mangle to (`macro_internal_`), and
  `dialable_servers` dials each name once, as its first (the harness's own)
  entry.
- `src/domain/model_access.rs` (`SessionModels`) and `AgentState::turn_agent_key`:
  an agent with its own usable API key (`agent_api_keys`) runs every turn on
  it without admission, and its session offers only that provider's models.
  Under prepaid credit `AgentKeys` never reports a usable key, so turns are
  admitted and run on credits through the gateway.

- `src/domain/models.rs` / `model_options.rs`: while Claude is routed
  through Vercel (`agent::gateway_models()` non-empty), the model select
  lists Auto and the gateway allowlist under vendor headings (Anthropic
  first, catalog names, no prices), and `supported_models` adds those
  `vercel/` ids to the advertised ones; with the switch off the picker is
  the flat list it always was.
- `src/domain/opencode/`: the in-process bot's sessions on an opencode
  runner (`ai-runtime` flag). `bridge.rs` rewrites the ACP traffic so the
  session behaves as this crate's: no `mcpServers` on session setup, the
  runner's rules (`agent_harness/runner/RUNNER.md`, `RUNNER_RULES`) and the
  owner's memory on every prompt and identity, instructions and the session
  note on the first (no turn id, no SDK guidance: direct tools), the runner switched to the session's model (Auto
  chosen per turn by the same `AutoModelSelector`) before each prompt, our
  model option instead of opencode's catalog, no `mode` option, only the
  `compact` command. `runner_config.rs` generates the runner's opencode
  config: both servers with `x-amalgament-catalog: direct` (the egress's
  starter set and tool search on `macro`, no code mode on `macro_internal`),
  no instructions file, the sandbox's shell and file tools allowed in its
  working folder, and the picker models the metered proxy serves, each limited to
  `compaction::funded_window` (`input`) and the prepaid output ceiling;
  `model_ids.rs` maps picker ids to wire ids (`vercel/<v>/<m>` → `<v>/<m>`,
  `anthropic/claude-x-5-5` → `anthropic/claude-x-5.5`) and config keys.
  `RigTurnEngine::memory` and `auto_model` hand the host the same instances.
- `RigTurnEngine::with_funding` (an `agent::FundedRuns`)
  runs each user-owned turn as one prepaid run, closed when the turn's task
  ends; the harness composes it under `every_feature`.

## Scope

- Owns: running the agentic loop in-process behind the same ACP contract as
  the sandboxed harness, so session log/fold/UI code is runtime-agnostic.
- Not here: sandboxed container sessions → `agent_harness`; the ACP wire
  shapes themselves → `agent_runtime_protocol`.

## Boundaries

- Depends on: `agent` (the turn loop), `ai_toolset`, `agent_egress`
  (`egress_mcp.rs`), `ai_billing`, `ai_usage`.
- Used by: `agent_harness_service` (its sole host, alongside
  `agent_harness` for sandboxed sessions).

## Recipes

- Add compaction/summarization behavior: `src/domain/engine.rs` →
  `src/rig_engine.rs`.
- Add a new tool gate or admission check: `src/domain/tool_gate.rs` /
  `src/domain/admission.rs` → `src/outbound/approval_gate.rs`.

Native user tools bypass the ordinary gate only when the final-draft review
finisher is installed; otherwise dispatch must resolve their actor normally.

Session tool schemas require `acting_as: requester | owner` for tools using
account access, including deferred tools. The gate resolves the selected account
through `TurnPrompter::acting_user()` and requests owner approval only when that
account differs from the turn's requester. System invocations have no requester.
Reviewed user tools retain the selection through confirmation and execute with
that account. Billing, memory, and session lifecycle remain owner-scoped. Model-context replay
retains notification ACP inputs and their replies; the transcript fold separately
omits system input from its message projection. PresentReview, GetReview and
DecideReview are eager internal tools.

A background session (`AgentSession::is_background`) whose opener gave it
instructions (`PrepareRoutineSession::instructions`), such as a routine draft,
runs on `ReplyDelivery::Unseen` (the harness's `reply_delivery`); an accepted
suggestion's run, opened without any, still streams. An unseen turn reads
`outbound/rig_engine/unseen.md` as its shared prompt, followed by those
instructions, so every session of its kind reads them back from the prompt
cache. Its shared block also lists the deferred tools by name and summary
(`NativeTools::unseen_listing`), without a conversation's guidance. It gets
no opener, skills or `<agent_session>` block, and runs at low effort where
its model takes one (`unseen_effort`). Its tools are a conversation's direct
tools without `AskUser`, with the same deferred list, and from the MCP
servers only `macro_internal`'s `SubmitRoutineDraft` (`unseen::DraftMcpTools`,
eager), which hands a draft back. `unseen::NothingLeaves`, outside the gate,
refuses before anything runs a user tool (a reviewed send), a delete
(`always_asks`), anything outward (`sends_outward`), the web tools and the
routine tools that save or run a routine: nobody would see an approval card.

Every conversation turn of a user's session runs on direct tools
(`ai_tools::tools_for(AiHost::AgentSession)`: eager tools plus `SearchTools` and
`LoadTools`), with no code mode: `chat_tools::WithoutCodeMode` drops
`ExecuteCode`, `DescribeCodeTools` and `ReadCodeDocs` from the session's MCP
tools, and no SDK documentation is picked (owner decision, 2026-11-25: the chat
AI works like an MCP client). No turn runs code mode, unseen ones included.
Summaries advertise no tools.

- Owner memory is composed by the memory domain on each read; daily generation is hosted by cognition, not agent turns.

## Checks

- `cargo test -p agent_inmem` (`SQLX_OFFLINE` unset).

## Gotchas

- A native tool call held for owner approval must watch `request_context.cancel`
  (`check_unless_cancelled`): the agent loop waits for running tools on cancel,
  so an unwatched hold keeps a stopped turn alive.
- No turn picks SDK documentation (`select_documentation`): a draft's opener
  gives the reference its code steps need in its instructions and prompt.
  `domain::entity_routing` is no longer wired into the engine.
- `auto` is a picker entry, not a routable id: `RigTurnEngine` asks its
  `AutoModelSelector` (Jev through cognition's named decisions, 1 s budget) per turn and runs
  Opus 5.5 (hard), Sonnet 5.5 (mid; never a non-Claude model, which prepaid AI
  cannot fund) or Claude Haiku 5.5 (simple, and
  whenever Jev is unavailable). Capability lookups go through
  `models::resolve`.
- Skill routing and the workspace map follow a deployment setting first
  (`domain::turn_feature`: `AI_SKILL_ROUTING`, `AI_WORKSPACE_MAP`, `on`
  unset or `off`), then, where PostHog flags can be read, the owner's flag,
  which can only turn them off; a failed flag read keeps `on`. The harness
  on prod has no PostHog key, so the setting alone decides there.
- Owners with the `workspace-map` flag (`domain::workspace_map`, wired in
  the harness) get `ai_tools::workspace_map` in each conversation turn's
  part, before the turn's documentation (`turn_system_prompt`); never in the
  shared block, so the prompt budget is unchanged.
- Owners with the `auto-skills` flag route each turn's request to their skills
  (`skills::domain::selection`, Jev, 1 s). Loaded skills are appended to the
  user message that loaded them in the model's copy only, and remembered per
  session in `SessionSkills` (memory; lost on restart). Eval:
  `route_evaluation` (ignored; needs `TYPESAFE_API_KEY`).
- Keep session-aware `NameSearch`, `ContentSearch`, and `ListEntities` native;
  legacy `ReadChat` must not appear in either runtime tool catalog.
- Every turn cuts tool results over `agent::ToolResultLimit`'s limit (about
  25k tokens) for the model and offers `ReadToolResult` to page through them.
  The stream, log and history keep the whole result; replay cuts it again, so
  build turn messages with `to_rig_messages_limited`, not `to_rig_messages`.
- `rig_engine::system_prompt` orders text from most to least stable for the
  prompt cache: the static Macro prompt (the cached shared block, the same for
  every agent), then the session's part, then the turn's (`with_turn`). Put
  anything that changes per turn in the turn part, never in the shared block;
  measure with `measure_prompt_cache_turns`.
- `outbound/rig_engine/prompt_budget.rs` pins the prefix every first message
  pays for: the eager tool definitions and the shared block are the same
  bytes for every person and build, go out in name order, and stay under a
  byte budget. `cargo test -p agent_inmem --lib prompt_budget -- --nocapture`
  prints each tool's and prompt section's size. Making a tool eager or
  lengthening the shared prompt raises every cold first message's price.
- Replay tool calls using `_meta.macro.toolName`; ACP titles may be human-readable
  MCP labels, so only use the title for older frames without tool-name metadata.
  An MCP tool's `mcp__<server>__<tool>` name rebuilds as the `McpToolCall` the
  live agent recorded (split by `mcp_toolset::unmangle`, the title as its
  display name when it differs), and its result keeps the mangled name. A
  failed turn's last text chunk is the failure reply the live history never
  held; replay strips it and keeps the turn. The reply may name the model
  and, when some tool calls finished first, opens with `STEPS_DONE_REPLY`
  instead of `TURN_FAILED_REPLY`; replay strips from either opening
  sentence (at the start or after a blank line) to the end.
- On a prepaid deployment (an engine that funds its turns,
  `TurnEngine::funded_route`) every model's conversation (an Auto session's
  by its target, Haiku 5.5, through `models::resolve`) gets one budget,
  `compaction::funded_window`: its window (the route's catalog window, else
  `models::context_window`), at most 200,000 tokens for cost, and under a
  long price tier (the route row's `long_tier_threshold`, read through
  `agent::vercel_route_limits`) the threshold over 1.3 (GPT-6 at 272,000
  keeps 209,230; Haiku 5.5 at 100,000 keeps 76,923). Summaries start at 60%
  of it. Compaction sizes the whole prompt: the conversation plus the
  prefix every request carries (system prompt, tool definitions), as the
  last response measured it (`agent::prompt_budget::PromptMeter`, kept in
  `Summarizing::prefix_tokens`), else the engine's estimate
  (`TurnEngine::prompt_prefix_tokens`). A turn refused for its size sets
  `Summarizing::forced`, so the next turn summarizes everything first and
  waits for it. A funded turn on any model also gives its loop the same
  budget (`agent::prompt_budget`), which trims the oldest tool results
  within a turn. A wrapping engine must forward `funded_route`.

## Related

- Rules: `.agents/rules/rust/architecture.md`

The in-process egress MCP client accepts the primary and explicitly configured
external egress bases, so tool catalogs can inspect paired-runtime sessions.
Keep route parsing limited to those configured bases.
