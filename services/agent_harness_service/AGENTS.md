# agent_harness_service

## What it is

The single deployed agent backend: sessions, chat and structured completions, public workspace
MCP, routine scheduling, and SSH/HTTP previews all run in this process. The
app-wide connection gateway remains a separate realtime service. Preview DNS,
HTTPS/SSH load balancers, and the retired projection queue have
network/resource-only Pulumi stacks; they do not host extra agent processes.

## Start here

- `src/lib.rs`: composition root (`run()`) — builds Postgres repositories, the
  container manager, channel/session services, and wires
  `macro.channels`-derived triggers into `macro.agent_sessions`. All modules
  live in the library so the crate compiles once and caches; `src/main.rs` only
  starts it (allocator, `MacroEntrypoint`, `run()`). Never add a `mod` to
  `main.rs`.
- `src/api.rs`: the full agent-session HTTP API (durable metadata/log reads
  plus live in-memory transport operations), composed from each domain
  crate's own router (`agent_session`, `agent_changes`, `agent_egress`,
  `agent_harness`).
- `src/model_providers/`: per-harness runtime adapters — `cursor.rs`,
  `macrod.rs`, `in_memory.rs`.
- `src/containers.rs`: Daytona sandbox lifecycle; local Docker opt-in.
- `src/sandbox_provider.rs`: `SANDBOX_PROVIDER` (`daytona`, `local`,
  `agent37`; unset keeps the default) and the agent37 arm. agent37 needs
  `AGENT37_API_KEY`, `AGENT37_TEMPLATE`, `AGENT37_DEPLOYMENT` and
  `AGENT37_EGRESS_ADDRESSES` (the egress host's public IPv4 addresses, never
  a name; each must be dedicated to egress, since an address entry opens
  every port on it); a missing one stops startup.
- `src/opencode_runtime.rs`: the in-process Macro agent's sessions on
  opencode runners. `containers.rs` asks it at every attach (open and
  resume): an owner the host setting names (`AI_RUNTIME_OPENCODE_OWNERS`,
  or everyone with `AI_RUNTIME_DEFAULT=opencode`), else whose PostHog
  `ai-runtime` flag is `opencode` when flags are readable, on a model the
  runner serves, gets a runner (`sandbox_provider::agent37_runner`,
  only with `AGENT37_RUNNER_TEMPLATE`), claimed twice at most, else the
  attach runs in process (`agent.runtime` = `opencode`, or a warn with
  `telemetry_event` `ai_runtime_fallback`). A routine draft
  (`ReplyDelivery::Unseen`) never gets one (`may_run_on_runner`): only the
  in-process engine refuses what a draft may not do. A fallback first drops the
  session's runner hold, so `session_token` and teardown go to the
  in-process agent. Every turn logs `agent turn routed` with the engine and
  `agent.model.chosen` / `agent.model.resolved` (Auto's pick). A runner
  turn with no progress for `OPENCODE_TURN_IDLE_SECS` (60 to 3600, unset
  300) is stopped by the session's turn watchdog, paused while a call is
  held for approval (`HeldApprovals`). A prompt whose model switch the
  runner rejects or does not answer in 10 s is never sent on the old model:
  it fails with a retriable `model_switch_failed` error. Every chat turn, in
  process or on a runner, has the session's runaway guard:
  `AI_TURN_MAX_TOOL_CALLS` (unset 40) and `AI_TURN_MAX_REPEATS` (unset 3).
  A fallback also deletes the session's runner instances
  (`abandon_runner`), so nothing keeps billing. Its `BridgeTransport` runs every ACP
  message through `agent_inmem::domain::opencode::bridge`, giving it the
  owner's memory (the in-process engine's own service) per prompt and an
  Auto turn's model (its `AutoModelSelector`). The runner's time is sandbox
  time on the owner's bill; it stops after `AGENT37_RUNNER_IDLE_MINUTES`
  (1 to 30, unset 10) with no traffic and is started again on the next
  attach. `AGENT37_RUNNER_SHAPE` is `2x4` (unset) or `1x1`. Runners dial
  the public egress site `EXTERNAL_EGRESS_BASE_URL` (https, required with the
  runner template), never the session's in-network egress base.
- `src/workspace_archives.rs`: the agent37 coding manager's
  `WorkspaceArchives` (an idle sandbox's saved workspace, between its
  delete and the next prompt's restore): one object per session at
  `agent-sessions/<session>/workspace.tar.gz` in
  `AGENT_SESSION_CHANGES_BUCKET`, the bucket the Changes pane's patches use.
- `src/sandbox_billing.rs`: the harness's `SandboxBilling` port over
  `ai_billing`'s `PgSandboxFunding`, paid by the session's owner read from
  the session row (non-billable and non-user-owned sessions refused). Built
  for agent37 only when `ENABLE_AI_USAGE_ENFORCEMENT=every_feature`, where
  it needs the authentication service client; otherwise sandbox time is not
  charged. There, startup refuses local Docker and Daytona with a key
  (`refuse_unbilled_sandboxes`). `AGENT37_STOPPED_DISK_DELETE` (unset is
  `true`) switches the stopped-disk sweep to alert-only when `false`.
- `src/code_project_sources.rs`: the team's code projects as a sandboxed
  coder's source, for both the harness (`CodeProjectWorkspaces`) and the
  egress (`CodeProjectGit`); filled once code projects are composed. The coder
  is listed by `GET /coding-agents` and the coding-agent tools, and anyone may
  prompt it, only when agent37 or local Docker runs (`sandboxed_coder_offered`
  in `lib.rs`). `HARNESS_REPO_URL` has no default.
- `src/runtime_gauges.rs`: one task recording, every minute, what the process
  holds per session as OTel gauges (`ahs.harness.workers`,
  `ahs.harness.hydrated`, `ahs.agent_session.active` (every runtime's actors),
  `ahs.inmem.store_sessions`, `ahs.inmem.live_agents`,
  `ahs.tokio.alive_tasks`); no per-session attributes.
- `src/trigger.rs`: turns channel/webhook triggers into sessions.
- `src/email_bounces.rs`: consumes `macro.email` (group
  `agent-harness-email-bounces`, from the latest offset) and hands each
  received message that could be a delivery report to
  `email::domain::bounce::handle_received` (see `crates/email`).
- The public `/unsubscribe/{token}` routes (`crm::inbound::unsubscribe_router`,
  no sign-in) mount at the API root (`with_unsubscribe` in `src/api.rs`).
  Links point below `AGENT_HARNESS_PUBLIC_URL` (read once,
  `ai_tools::unsubscribe_public_base`; Amalgament renders
  `https://<site>/agent-harness`, the edge route), never
  `AgentHarnessServiceUrl`, which is in-network. It is an optional setting
  with no per-environment default on purpose: a default would point links at
  another deployment. Unset or not https, the harness starts, logs it, and
  refuses every worker email and every email-tool send to a CRM contact
  (`DndError::NoPublicUrl`).
- `src/pull_request_archive.rs`: consumes `macro.github_pull_requests` (group
  `agent-harness-pull-request-archive`) and auto-archives sessions whose
  linked pull requests finished (`agent_session::domain::auto_archive`), and
  ends their work registrations first
  (`agent_session::domain::work_registration`).
- `src/internal_mcp.rs`: the internal MCP server exposed to running sessions.
  `internal_mcp/routine_drafts.rs` adds `SubmitRoutineDraft`, listed only to
  a routine draft's session (hidden, background, given instructions) and
  run as its owner before the actor gate: it checks the routine through the
  scheduler (`SchedulingRuntime::draft_submissions`,
  `CheckCaller::DraftSession` with the authenticated session's id) and
  answers `ok`, `problems` and failing `steps`.
- `src/anthropic_gateway.rs` + `src/anthropic_gateway/`: `/anthropic/v1/messages`
  and `/anthropic/v1/messages/count_tokens` on the egress listener, for runtimes
  on Macro credits (Claude Code on a Macro computer). Both values come from
  the `macro_internal` MCP server in `session/new`/`load`/`resume`:
  `ANTHROPIC_BASE_URL` is its URL with `/mcp/internal` replaced by
  `/anthropic`, and `ANTHROPIC_AUTH_TOKEN` is the session egress token from
  its `Authorization: Bearer` header (re-minted on every attach, so restart
  the runtime with the latest one). Only sessions whose bot runs on a live Macro
  computer harness (`harnesses.computer_id`) are served; anything else, a
  failed lookup included, is a 403 with nothing forwarded. The
  `enable-macro-computers` rollout is not checked: it limits selling
  computers, not using them. Requests pass through unchanged with
  `ANTHROPIC_API_KEY`; only `anthropic-version`/`anthropic-beta` are
  forwarded. Models are a const allowlist (`ALLOWED_MODELS`, each mapped to
  its `ai_pricing` id, including the image’s bundled Claude Code Opus 4.8 and Sonnet 4.6
  defaults). `messages` is admitted as `AiFeature::AgentSession`
  for the session owner, and its `usage` (SSE `message_start`/`message_delta`
  or the JSON body) goes to the process's settling recorder, which charges
  only under `ENABLE_AI_USAGE_BILLING`. A caller that hangs up mid-stream does
  not stop the read: the rest is drained (up to ten minutes) so its usage is
  still recorded. Span: `anthropic_gateway.messages`.
  `/brain/anthropic/*` serves agent teammates' brains the same way, but
  authenticates the agent's own Macro API key (`anthropic_gateway/brain.rs`)
  and counts usage against the agent account, with no session entity. It
  serves only agents with `enable-agent-teammates` on for their creator
  (`BrainRollout` over `agent_credentials::rollout`; PostHog never targets an
  agent's own account; a deleted creator falls back to the team owner; no
  provider, no one to follow or a failed load refuses with
  403). Agent git and agent MCP keys share the same check.
- `src/sandbox_model_proxy.rs`: the egress's `MeteredModels` for
  `/model/v1/messages` (agent_egress), over `agent::MeteredModelProxy`, each
  call a `PrepaidRun` charged to the session owner as
  `AiFeature::AgentSession`. Only when `SANDBOX_MODEL_PROXY_ENABLED` is true
  (default false); on, startup fails without
  `ENABLE_AI_USAGE_ENFORCEMENT=every_feature`, the authentication service
  client or `AI_GATEWAY_API_KEY`. Unlike `/anthropic/v1/messages` above, it
  meters through `MeteredHttpClient` (hold before sending, prepaid refusal).
  Prepaid deployments mount neither the Anthropic gateway (`/anthropic/*`,
  `/brain/anthropic/*`) nor the speech gateway on the egress listener
  (`egress_model_gateways` in `lib.rs`): both forward first and record
  usage after, so a key added later cannot reopen an unmetered model route.
- `src/speech_gateway.rs` + `src/speech_gateway/`: `/brain/inference/stt` and
  `/brain/inference/tts` WebSockets on the egress listener, for agent
  teammates' calls (`MACRO_SPEECH_URL` in the enrollment). Same brain key,
  `enable-agent-teammates` check and admission as `/brain/anthropic`; the upgrade query must be exactly
  `model=deepgram/nova-3` (STT) or `model=deepgram/aura-2` (TTS). The gateway
  opens LiveKit Inference with a 60-second `inference.perform` JWT signed with
  `LIVEKIT_API_KEY`/`LIVEKIT_API_SECRET` (both empty: speech is off; one
  alone fails startup) and relays events. `protocol.rs` pins the session:
  Nova-3 English STT on mono PCM16 16 kHz, Aura-2 TTS as PCM16 24 kHz with a
  catalog voice; a second `session.create`, an unknown field or a changed
  voice closes the socket. Forwarded PCM seconds and synthesized characters
  are recorded once, when the socket closes, against the agent
  (`livekit-inference-deepgram-*` pricing rows). Upstream error details stay
  in logs. Span: `speech_gateway.session`; never record transcripts or text.
- `src/voice_gateway.rs`: `GET /voices` and `GET /voices/{model}/sample` for
  team admins behind `enable-agent-teammates` (`team_agents::domain::voice`).
  The Deepgram catalog (Aura-2 only) is cached for a day, and each voice's
  fixed-line WAV sample per process, billed to the admin's team when it is
  synthesized.
- `src/computers/agent_enrollment.rs`: the operator's `AgentEnrollmentSource`;
  every computer creation asks the auth service's internal
  `/internal/team_agent_enrollment` route, so an agent computer never enrolls
  without its agent.
- `src/computers.rs`: passes shared computer/pairing IDs and validated Macro buyer IDs
  directly between the hosted-runtime and harness services; configures the optional fleet operator, runs fleet effects,
  timers and reconciliation, and reports macrod presence. `COMPUTERS_FLEET` selects
  `incus` or local-only `docker`; absence means no attached fleet, emits one startup
  warning and starts no operator. Selected groups remain strictly validated.
  Shutdown stops computer passes through the shared CancellationToken and waits
  on their TaskTracker; fleet effects drain for up to thirty seconds and release
  unfinished leases. See hosted_runtimes' AGENTS.md for redeploy grace,
  bounded effect execution, and hard-kill recovery.
  `COMPUTERS_IMAGE` names the versioned image new computers are created
  from: an Incus alias such as `macro-box/2026-11-10`, or a Docker tag;
  `COMPUTERS_AGENT_IMAGE` the agent-mode one agent teammates' computers get
  (`macro-box-agent/2026-11-10`, `macro-box-agent:latest`). Each
  computer records its own image; updates go through hosted_runtimes' image
  update routes, never by changing this value for existing computers.
  HostedHarnesses pairing records the buyer as the harness owner, but the
  harness belongs to the computer's team: its owner and admins manage it
  (Claude sign-in included) and every member can run agents on it.
  `src/computers/default_agent.rs` creates the team's `<buyer first name>'s Agent`
  (`Agent` without one, read from `macro_user_info`) coding agent through
  `BotService::create_agent` as the buyer (macrod harness, `default` model, all
  channels, owner connections, the bots default of bypassing permissions on a
  computer), skipping a harness `HarnessAssignments::bots_on_harness` already
  lists; the handle is the settings editor's slug, suffixed past handles the
  buyer sees. `HostedHarnesses::revoke` revokes the harness, then deletes every
  agent bound to any harness the computer had (`HarnessAgentDeletion`); computer
  harnesses keep their agents bound when deleted, so a retry still finds them.
- Computer lifecycle and gateway adapters carry canonical `ComputerId` and
  `HarnessId`; unwrap only at the harness/storage boundary.
- `src/computers/claude.rs`: Claude sign-in on Macro computers. All routes
  require the caller's `enable-macro-computers` flag through
  `hosted_runtimes::domain::rollout::ComputerRollout` (missing providers/flags
  and evaluation errors return 403) and an attached fleet (503).
  `POST /harnesses/{id}/claude-sign-in` → `{url}`,
  `POST /harnesses/{id}/claude-sign-in/complete` `{code}` → `{signedIn}`
  (a rejected code returns 422 with `code: "invalid_code"`),
  `POST /harnesses/{id}/claude-sign-out` → `{mode}`, and
  `GET /harnesses/{id}/claude-mode` → `{mode, account?}` (all manage rights).
  The sign-in link must be `https://claude.com` or `claude.ai` at exactly
  `/cai/oauth/authorize` or `/oauth/authorize`. A reported login needs a
  credential id of at most 100 `[A-Za-z0-9:._-]` bytes and an expiry no more
  than 400 days out (past expiries are real and allowed).
  The account has a signer, sign-in time and expiry, never an email or plan:
  Claude's setup-token credential names no account. Each route runs in a
  tracked task, so a completion whose caller left still records its signer.
- `src/computers/harnessd.rs`: `Harnessd` runs one `harnessd_protocol`
  request per `Fleet::exec(computer, ["harnessd"])` (request on stdin, one
  answer line on stdout) and writes the computer's Claude login rows from
  harnessd's status, under a per-computer Postgres advisory lock held from the
  command through the status read to the write. The lock is a session
  advisory lock, like the agent-session lock, taken with
  `pg_try_advisory_lock` on a dedicated pool of 4 connections (5 s acquire
  timeout): a computer another request holds answers 409 Busy at once, and
  the status pass skips it. The
  `ClaudeStatus` pass (every 60 s) refreshes every awake computer under the
  same lock (a sign-in nobody finished ends there once it is ten minutes old), and `sign_in_ahead.rs` refreshes on connect and then starts a
  sign-in when setup is unfinished or the credential expired. Spans:
  `computer.harnessd.command`/`.refresh`/`.refresh_all`.
- `src/computers/claude_expiry.rs`: the notices of the operator's
  `ClaudeSignIns` pass (every 60 s), whose sign-ins come from
  `hosted_runtimes::outbound::pg_sign_ins::PgClaudeSignIns` (active Claude
  logins with signer, `expires_at` and last notice, through harnesses'
  repository; the status pass lists awake computers with
  `ComputerOperator::awake_computers`); `IngressClaudeSignInNotices` addresses the team's owner and
  admins (`teams`) and sends `agent_sign_in_expiry` (agent `claude`; inbox, gateway, push)
  on the harness entity, with an id derived from harness, sign-in, stage and
  expiry so replicas and retries never notify twice.
- `src/computers/setup_notice.rs`: `IngressSetupNotices`, the operator's
  `SetupNotices` port: sends the buyer `computer_setup` (ready, or failed with
  the status's failure reason; inbox, gateway, push) on the team entity, with
  an id derived from computer and outcome (plus `failed_at` for a failure).
  An agent teammate's computer goes to the agent's inviter instead, with
  `agent { userId, name }` read from `team_agents` (`PgTeamAgentsRepo`); a
  removed agent, or one whose inviter is gone, sends nothing.
- `src/public_mcp.rs` + `src/public_mcp/`: public workspace MCP and OAuth;
  reuses the harness tool context and retains bearer authentication. Wherever
  the harness can run code (not under prepaid AI), API keys and agents get
  only `ExecuteCode`/`DescribeCodeTools`/`ReadCodeDocs` on `tools/list`
  (`tool_service.rs`) and can call only those; a native tool named directly
  is refused. A person's own OAuth MCP client gets the direct tools beside
  them, listed and callable, its own prompt being the approval
  (`direct_tools_in_code_mode`; owner decision 2026-11-26), since a program
  cannot make a change that reaches people outside the workspace except
  through `sendConfirmed`/`createConfirmed`, which hold. ChatGPT gets the
  direct tools: its plugin directory refuses generic executors.
  A sandboxed coder reaches this server through the egress, which lists it
  direct tools (the direct starter set, its core of lookups, apps and the
  code-project tools, and the meta-tools) when a Deno runtime
  (`deno_binary`) is configured (`with_compact_sandbox_catalog` in
  `lib.rs`); the server itself serves every caller as before, and
  `internal_mcp.rs` gives a managed-sandbox token no code mode.
  `public_mcp/tool_service/test/managed_sandbox.rs` pins that listing's size.
  `src/code_mode/ui_commands.rs` carries `macro.ui.open`: turn facts from
  the session repo, the `enable-agent-navigation` flag, Redis budgets and
  the gateway `ui_command` send.
  `src/code_mode/connected_apps.rs` serves a running execution's
  `macro.connectedApps` through the in-process egress service; a scoped
  session's code is refused it, and its turn calls no remote MCP tool
  directly either (`ScopedToolGate::refuse_remote_mcp`).
  Code execution's destination list in `src/code_mode.rs` (`SdkHost`) also
  includes the configured editing worker, whose comment-mark endpoint requires
  a scoped document token; this does not grant permission to edit document
  content. The test `every_sdk_host_holds_a_scoped_credential_to_its_scope`
  fails for a host the SDK can reach (`code_mode_assets::HOSTS`) that isn't
  an `SdkHost`, and records how each host's service holds a scoped session's
  credential to its scope: `propagate`, `enforce_signed_scope`, or no Macro
  credential accepted. A new host picks one before it ships.
  `agent_actions.rs` charges connected agents' writes to platform credits,
  refuses code runs, and limits calls per person; each is off unless its
  `AMALGAMENT_*` config is set.
  Starting and driving agent sessions (`DispatchCodingAgent`,
  `CreateAgentSession`, `ManageAgentSession`) is not refused and costs no
  write: the session is the caller's and billed to them like any other, and
  the caller's AI credit is checked before anything that runs the agent
  (`AgentActions::from_config` takes the process's `AiAdmissionService`);
  stopping, renaming, archiving or deleting a session is never checked.
  The caller's own routines (`CreateRoutine`, `UpdateRoutine`, `RunRoutine`)
  work the same way, checked as `AiFeature::Automation` on create and run;
  Every delete (`agent_egress::domain::approval::deletes`: `Delete*`,
  `Remove*`, `MoveToTrash`, `DropDraft`, `DisconnectConnection`, deleting
  `QueryDatabase` SQL, read from its tokens by
  `database_sql::statement_deletes`, so quoted text never counts) is held
  for the person's approval, never charged (`public_mcp/held_deletes.rs`,
  `crates/held_approvals`): the tool answers `waiting_for_approval` with the
  page `/app/approvals/{id}` (also an `agent_message` inbox note), the person
  decides there (`/held-actions/{id}`, own session only), and the identical
  call then runs once; a `QueryDatabase` row delete is bound to its previewed
  rows and removes exactly those or nothing. This server cannot ask mid-call:
  it is stateless, and rmcp's stateless transport refuses a client's answer
  to a server request. Without held deletes wired, a delete is refused with
  a pointer to the workspace. The workspace's own AI is the exception, and
  is decided before the held-delete check (`public_mcp/in_app.rs`, owner
  decision 2026-11-25): a call carrying an in-app session's provenance
  (`ManagedAgentSession`, from the egress-minted token) is charged as the
  in-process engine charges it, never as an agent action
  (`AgentActions::admit_in_app`), keeps the blocked tools the in-process chat
  offers (`IN_APP_UNBLOCKED` in `agent_actions.rs`, pinned to
  `tools_for(AiHost::AgentSession)` by a test), and its delete runs once when
  the egress card for that exact call (session, JSON-RPC id, tool,
  arguments) was approved (`CardApprovals`, claimed once). ChatGPT gets these tools too; only
  `BashCodeExecution` and `TextEditorCodeExecution` stay hidden from it.
  `src/public_mcp/connections.rs` serves `ReadConnection`, `CallConnection`
  and `DescribeConnection` in every mode and to ChatGPT too: the caller's own
  connection or a teammate's share (sharing rules, use log), the
  do-not-contact gate and the outside-action meter (charged to the caller),
  rate limited as `ActionClass::ConnectedApp`. `DescribeConnection` without
  `app` lists every usable account per app (`ShareGate::usable`): the
  caller's own (`account: "own"`) and each teammate's share (its share id as
  the key, the owner's profile name, never an email, and its mode); the run
  tools take that `account`, and without it use the caller's own, else the
  first share. `DescribeConnection` with
  `app` lists a page of action names and one-line descriptions (`query`
  filters, `offset` pages, about 12k characters at most); with `action` it
  returns that one action's input schema. `ReadConnection` (annotated
  read-only) runs only actions the provider marks read-only and not named
  like a send, delete or payment (`is_outward`). `CallConnection` (annotated
  destructive, open-world) runs the rest on call: the MCP client's own tool
  approval is the person's confirmation (owner decision 2026-11-20). An
  action named like a delete (`names_a_delete`) runs through neither, and
  view-only shares refuse outward actions. One audit log line per call.
  `src/public_mcp/analytics.rs` builds PostHog `$mcp_initialize`,
  `$mcp_tools_list`, `$mcp_tool_call` and `$mcp_auth_failed` events
  (PostHog MCP analytics schema) and sends them through
  `src/server_analytics.rs`.
- `src/server_analytics.rs` + `src/server_analytics/`: the one PostHog
  capture for server events, on only with `POSTHOG_CAPTURE_API_KEY`
  (`POSTHOG_CAPTURE_HOST` defaults to the US origin; never
  `POSTHOG_API_KEY`, which also turns on flagged features). A bounded queue
  (10,000; full drops) drained by one task into `/batch/` posts; a failed post
  is logged at warn and dropped. People are the web app's opaque id
  (`analytics_client::opaque_distinct_id`) with their team as the `team`
  group (cached 10 minutes). It also carries `routine_run_finished` and
  `integration_connected`/`integration_disconnected`. `generations.rs` installs the agent crate's
  observer, so every metered model attempt in the process is one
  `$ai_generation` (no content, ever); `turns.rs` installs its turn
  observer and gives both session services `SessionTurns`, so every
  agent-session turn on any runtime (OpenCode, Cursor, `macrod`, in-process)
  is one `ai_turn_finished`, read off the session actor's ACP frames;
  `exceptions.rs` is `main`'s
  `MacroEntrypoint` error hook: ERROR events from harness and agent targets
  as `$exception`, once a minute per call site and 30 a minute at most.
- `src/cognition/`: existing chat, completions, and integrations; the library
  also exports their OpenAPI document.
  `src/cognition/service/integration_analytics.rs` sends PostHog
  `integration_connected` / `integration_disconnected` for native MCP servers
  and Pipedream apps through `src/server_analytics.rs`, from the router hooks
  wired in `src/cognition/server.rs`.
  `src/cognition/api/confirmed_actions.rs` runs a confirmed tool as the
  caller: `POST /cognition/email/send-confirmed` (`SendConfirmedEmail`, the
  SDK's `email.sendConfirmed` and `EmailMessage.forwardConfirmed`) and
  `POST /cognition/calendar/events/create-confirmed`
  (`CreateConfirmedCalendarEvent`, `calendar.createConfirmed`): the only
  immediate send or create open to an agent's program besides a review.
  The quoted `userConfirmation` authorizes nothing (owner decision,
  2026-11-25): a session's program gets a card for the exact call
  (`src/confirmed_approvals.rs`, over the egress's `ask_program_outward`,
  keyed by turn, tool and canonical arguments without the quote, single
  use), and its rerun runs once the sending account's person approved it; a
  program with no session (a routine's step, public MCP code) is held for
  the person's approval in the workspace (`src/outward_holds.rs` over
  `crates/held_approvals`: an inbox note linking `/app/approvals/{id}`) and
  sent the moment they approve it, once (`ConfirmedToolRunner`); the call
  answers 409 `Waiting for your approval`, which the routine run records. A
  worker's custom-connection change that names a person is held the same
  way (`WorkerPersonWrites`, after do-not-contact) and goes out on the
  identical rerun after approval, once. A native call that needs a person,
  made by the in-process agent in a session nobody attends (a routine's
  run, a routine draft), is held the same way through
  `UnattendedNativeHolds` (the gate's `with_unattended_holds`), bound to its
  session (`agentSession` in the binding); it survives the turn and runs
  once, as that session's own tool, the moment its person approves it
  (`NativeToolRunner`, `HeldOutward::with_native_runner`, preferred over a
  tool's own runner for such a hold, a confirmed send included). It runs in
  the session's scope, read back first (`RepoHeldSessions`): the session
  must still exist, be active and be the approver's, and the call is
  attributed to its agent, metered as its billing's feature for its owner
  and recorded against it (`session_context`, as `rig_engine` scopes a
  turn's tools); otherwise nothing runs. Its outcome goes to their inbox
  (`HeldOutcomes`). `HeldOutward` decides every held
  action on `/held-actions/{id}`, held deletes too; a person's own call
  runs. The tool itself refuses
  unless `RequestContext::person_approved`, which only the native gate's
  `NativeToolVerdict::RunApproved`, this route and a public MCP client's
  direct call set.
  A scoped hidden session's chat messages and structured completions take
  no tools (`tool_selection::tools_refused_to_current_session`): tools run
  with the person's full access, past the scope its credential carries.
- `crates/web_search` owns `POST /web/search` and `/web/fetch` (mounted in
  `src/cognition/api.rs`, rate limited per user through cognition's Redis) and the
  `WebSearch`/`WebFetch` tools; `TAVILY_API_KEY` comes from Doppler `shared_ai`.
- Cognition chat requests are shaped for the prompt cache: the full toolset is
  wrapped in `DeferredToolSet` (only `EAGER_TOOLS` schemas go out; the rest
  load with `LoadTools`, as the tool-use prompt says), each earlier message
  keeps its own attachments (`util/chat_message/ai_request.rs`), and the
  client's `additional_instructions` (open items, current time) go on the
  newest user message, not the system prompt (`stream/chat_message.rs`).
  The system prompt is split (`chat_system_prompt`): the tool-use prompt,
  the same for everyone, is cached apart from the sender's memory, so a chat
  by another person reads it back. Keep anything personal out of the first
  part.
  Each turn gets a fresh `agent::ToolResultLimit`, set on the loop and on
  `ToolServiceContext::tool_results`: the model reads at most about 25k
  tokens of any tool result, this turn's or replayed, and pages through the
  rest with `ReadToolResult`, which chat always sends eagerly.
- `crates/universal_input` owns Command K's authenticated `/universal_input/classify`
  and `/universal_input/extract` routes, mounted directly by `src/api.rs`. The root
  composes staged search type/field extraction and Clairic content extraction
  with Nemotron temporal extraction and the shared admission/usage services.
  It also mounts the internal `/universal_input/thread-due-date` route, which reads
  a thread's due date for `email_focus_worker` and meters it as `EmailFocus`.
- `src/workers.rs`: workers (`crates/workspace_workers`), only when
  `WORKERS_ENABLED` is `true` (default off; off, there are no routes,
  listener, sandbox or sweeper, and worker routines are refused). The `/workers`
  routes go on the public listener; the run-call routes a running program
  uses are served alone on a loopback listener bound at startup, and that
  address is the sandbox's only network destination. Worker runs use their
  own `ExecutionService` (4 slots, 256 MiB heap, 5 min), never code mode's.
  `PurchaseCheckMeter` is the Phase 1 meter: no charge and nothing
  recorded; a run starts only for a linked organization that has bought
  credits (the read-only import check, never the AI credit check); unlinked
  people are always refused. Routines run workers as their owner through
  `RoutineRuns`. A sweeper runs every 5 minutes. `workers::HostConnections`
  serves `worker.connections.call`: the person's own live connection from
  the chat rows, the provider's `execute_tool` (its own client, counted in
  `composio_proxy_usage_daily`), the installed do-not-contact gate, and the
  installed outside-action meter (staff unbilled there; with outside actions
  off nothing is metered, as for chat).
- Code projects (`crates/code_projects`) are mounted at the API root as
  `/code/projects` only when `CODE_PROJECTS_ENABLED` is true. The host alone
  holds `CF_ARTIFACTS_TOKEN`; `CODE_PROJECTS_ACCOUNT_ID` is the Cloudflare
  account (32 hex characters, required when enabled), `CODE_PROJECTS_NAMESPACE`
  selects the Artifacts namespace and `CODE_PROJECTS_CACHE_DIR` is a 0700 Git
  cache. Enabling also marks the code-project tools as wired
  (`ai_tools::mark_code_projects_wired`), so they are offered only then. When
  enabled, an hourly sweep purges projects past their 30-day deletion window
  and stops on service shutdown.
- `src/project_workers.rs` joins the two: with both `CODE_PROJECTS_ENABLED`
  and `WORKERS_ENABLED` on, a code project of kind `worker` runs as a worker
  (`ProjectWorkerRuntime` hands each built main version to the workers
  service), and `EditWorker` on such a worker saves its project's files
  (`ProjectsForWorkers`). With workers off, a worker project is files only;
  with code projects off, neither exists.
- `src/content_posts.rs`: the Content app's scheduled social posts
  (`crates/content_scheduler`): each post's approval is a held action kept
  open until its time (`HeldOutward::hold_until`, `ScheduledSocialPost`), its
  media are documents read as the owner and handed over as presigned URLs.
  `run()` in `lib.rs` runs `PostScheduler` every 15 s on its own tracker
  (only with a connections provider) and sends through the provider's
  `execute_tool`, counted like other Composio calls and metered as the
  person's outside action; `/content/*` routes mount in `cognition/api.rs`.
- `src/scheduling.rs`: routine HTTP routes and background scheduling;
  domain/adapters live in `crates/scheduled_action`. Its run observers send
  `routine_run_finished` analytics (through `src/server_analytics.rs`) and, for every run, an inbox-only
  `routine_run_finished` notification to the owner
  (`src/scheduling/routine_run_notifications.rs`), which names a
  sub-routine's run "<name> · from <parent>". `with_run_sessions` hands the
  scheduler the code-mode invocation lookup so a routine an Ask AI step's
  session creates becomes its run's sub-routine. AI drafts routines
  (`POST /scheduled-actions/drafts`) in a hidden session of the in-process
  agent, which runs a background session given instructions at low effort
  and delivers its replies unseen (`containers.rs`, `reply_delivery`), on
  direct tools; the session hands its routine back with
  `SubmitRoutineDraft` (above), not code mode.
  Before the session starts, a fast call on the router names what the
  words refer to (`src/scheduling/routine_drafting.rs`:
  `RouterDraftModels` admits and bills it as the person's automation
  usage), and `SearchNames` looks channel, folder, document and task
  names up with the existing name search (document storage's
  `/internal/search` and `/internal/search/channel/name`, exact match, as
  the person, five-second timeout), comparing names exactly itself. A
  name whose search fails, runs out of time, or has more hits than one
  page (newest first) without two exact matches goes to the session,
  which also looks up the other kinds. `routine_code.rs` gives the
  session each SDK area it needs
  (`area_reference`: the area's index, guidance and declarations, then
  the generated types they import). `scheduling.rs` composes the drafter
  after the service with its
  `scheduled_action_draft` store, the code-mode check lookup
  (`CorrelationSessions`, for a program's `macro.routines.check`) and
  activity (`ActivityCreations`), and the
  sweep of drafts a stopped process left.
  Background drafts (`/scheduled-actions/draft-jobs`, `DraftJobs`) run on
  the scheduling `workers` tracker under `stop_workers`, so shutdown fails
  the ones still drafting as interrupted within `SHUTDOWN_TIMEOUT`; they
  share the draft store, push `routine_draft_update` through the connection
  gateway, and the same minute's sweep fails drafts whose replica died.
  Routine code steps run through `src/routine_code.rs`,
  on routines' own Deno executor (own slots, CPU limit, lower priority) and
  type checker, with a token for the owner's access (`mint_for_routine`):
  attributed to Macro acting for them, or, when the routine sets
  `dangerously_operate_as_user`, to the owner with no agent badge. Every such
  token carries the routine id, which the events its writes produce keep, so
  they never start routines. A dry run's token (a code upgrade's check of a
  rewritten step, at run time or in the startup sweep) also signs the
  `dry_run` scope (`routine_claims`), so every SDK host refuses its writes
  even when code gets past the dry run inside its process.
  Routine suggestions (`src/scheduling/routine_suggestions.rs`) read the
  newest 100 messages (labels, 500-character snippets) through
  email_service's internal recent-messages route and the person's connected
  Pipedream apps. Generations (`crates/suggestion_generation`) run their
  suggestions and routines sessions hidden on the free tier's model, each kind
  gated on its flag (`enable-suggestions`, `enable-routine-suggestions`).
  `scheduling.rs` sweeps generation sessions a stopped process left open
  every minute and starts nightly generations every five minutes, once the
  process is ready.
  Accepted background prompt suggestions run in hidden, billable sessions of the
  in-process Macro agent (`SuggestionRunSessions` in `scheduling.rs`, which reads
  every page of a session's activity for what it created, each item once). Runs
  move from their sessions' lifecycle events and a reconcile sweep every five
  minutes. Reply suggestions read who they wait on from their email thread or
  channel message through `ItemReplyWaits` (`crates/suggestions`), built over
  the email repository and the shared pool. The suggestions routes are served
  here too, and `scheduling.rs` runs
  suggestions' resolution consumer (group `suggestions-resolution`) and runs
  consumer (group `suggestions-runs`, both `crates/suggestions`) beside the
  event intake, under the same readiness gate and shutdown.
  A routine's code steps are checked together, one file each; the owner's
  time zone for `run.timezone` comes from their primary calendar
  (`CalendarTimeZones`).
  A step waits up to five minutes for one of `ROUTINE_CODE_SLOTS` before its
  credential is minted, so its token and 30-second limit start when it runs;
  a step that never gets one fails with "Amalgament was busy running other
  routines".
- `src/preview.rs` + `src/preview/`: preview control routes, public HTTP and SSH listeners;
  lease/ticket and authorization logic lives in `crates/agent_preview`. The shared
  pool stores replica ownership and credential hashes; startup and ten-second
  heartbeats register this process's private HTTP address for direct forwarding.
- `src/agent_git.rs`: agent teammates' workspace repos (`crates/agent_git`)
  under `/agent-git` (smart HTTP plus the internal create/ensure/delete API;
  `AgentGitServiceUrl` points here), merged outside the gzip layer. Storage
  is EFS at `REPO_STORAGE_ROOT` (`/data/agent-git`, the
  `agent-harness-service` stack's file system and access point), chosen
  because it is the simplest store git can use directly that both replicas
  share. Each repo's push budget is a row in Postgres and each receive-pack
  (and create/ensure/delete) holds a per-repo Postgres advisory lock, so the
  replicas never interleave writes to one repo; git's lockfiles on EFS are
  the second guard. Startup fails without git and `git-http-backend`, or
  without the directory; shutdown drains running git processes for up to
  8 s. Config: `REPO_STORAGE_ROOT`, `MAX_REPO_SIZE_BYTES`,
  `PUSHES_PER_MINUTE` (required; locally the `agent_git_repos` compose
  volume and 500 MiB / 30).
- [Consolidation guide](../../docs/guides/consolidate-agent-services.md):
  Doppler migration, retirement order, OAuth provider cutover.

## Scope

- Owns: the deployed process wiring every agent-session domain crate
  together — not the domain logic itself, which lives in `crates/agent_harness`,
  `crates/agent_session`, `crates/agent_changes`, `crates/agent_egress`,
  `crates/folds/agent_fold`, `crates/agent_inmem`, `crates/agent_trigger`.
- Not here: coding-agent business logic for a specific runtime (e.g. Cursor
  API calls) → `crates/codex_connection`, `crates/codex_cloud_agents`.

## Recipes

- Add a new agent-session route: the owning domain crate's `inbound::axum_router`
  → mount it in `src/api.rs`.
- Add a new model/runtime provider: `src/model_providers/<provider>.rs` →
  `src/model_providers/mod.rs` → wire into `src/lib.rs`.
- Inspect a session's protocol log: `just session-log <channel_id>`.

## Tool contracts

- Internal session tools require explicit `acting_as`, resolved by the shared gate, plus existing owner/edit authorization. SDK executions choose one account for the whole program; review decisions use the saved acting account. Keep their restricted prompt/stop route separate from human approval controls.
- A mapping review's draft is `{planId}`: presenting it ties the proposed
  mapped import to the review (`attach_mapped_review`), it is never
  `approvable` from chat, and only the person submitting it on the card in
  their own signed-in session starts the copy (`start_mapped_import`; the
  gate is `person_only` in `agent_code_mode`). Proposals are funded through
  `ImportJobs::funding` (a `PrepaidRun` on prepaid deployments).
- A reviewed `SendEmail` or `CreateCalendarEvent` reaches the outside-action
  meter as a person's call only when the person submitted the review on the
  card in their own signed-in session (`ReviewSubmitter::Person`,
  `review_request` in `src/code_mode/reviews.rs`), the only way either is
  submitted (`DecideReview` and other credentials are refused, owner
  decision 2026-11-25).
- An import review's draft is `{source, excluded, shared, personal}` (`source` is `notion`, `linear`, or `jira`): the rows the owner left out and the rows whose sharing they flipped, passed to `start_workspace_write` as `NotionWriteChoices`.
- One `ai_tools::ImportJobs` serves the whole process: session tools, public MCP, and `cognition::build` (the `/import/*` routes and the only stalled workspace-import sweeper, which adopts Notion, Linear and Jira runs) share it, and `run()` in `lib.rs` hands running imports over on shutdown (`ImportJobs::hand_over`).
- The import service registers read-only Notion, Linear and Jira Pipedream readers wherever it is built (`cognition/server.rs` and `ai_tools::build_context`, which public MCP reuses). Authenticated `/import/workspaces/{source}` report and `/cancel` routes serve the shared review card; `/import/notion` remains for existing clients. Workspace tools stage reviewed plans; they never write upstream.
- The agent approves a presented import review after its account holder says yes in chat by submitting it with `DecideReview`: `Actions::session` reports the turn's prompter from `agent_session.turn_prompter`, and `approvable` refuses an import whose plan is not `ready` for that review. Email and calendar reviews are sent only from the card.
- Presenting an import review ties its plan to the review and the session (`attach_workspace_review`); the import then produces `import.planned` and `review.settled` for that session itself, in the run's transaction (`crates/import`).
- The owner connecting an app a session asked for produces an `app.connected` event (`agent_harness::domain::app_connections`).

The composition root wires `PgExternalReplyStore` into the harness and recovers
unfinished external chat replies alongside conversation recovery every ten seconds.
Both the backend and macrod's source-message action IDs are required for replies
from newly triggered external chat turns to finish in their channel threads.

The cancellable, tracked notification worker calls `recover_notifications`
every two seconds. It routes delivery and acknowledgments through each
session's serialized worker. Internal producers use
`POST /agent-sessions/internal/notifications`; only internal credentials may
produce events, independently of public session control.

## Canvas media

- `RenderCanvas` promotes only its explicit top-level `modelMedia` contract to at most two bounded native PNG blocks; pixels are removed from text and structured JSON, nested scene media is never promoted, and this adapter never fetches image URLs.

## Checks

- `cargo test -p agent_harness_service` (`SQLX_OFFLINE` unset). Add
  `-- --include-ignored` with Deno 2.9.6 on `PATH` for the real-runtime
  routine code tests.
- `just check` (`SQLX_OFFLINE=true cargo check`).
- `just run-local` — needs `DAYTONA_API_KEY`, `DAYTONA_SNAPSHOT`,
  `GITHUB_TOKEN` in the environment or a local `.env`.

Code-mode credentials sign the session bot for SDK attribution and the selected
user for API authorization; owner approval is required only for cross-account
access. Lifecycle, runtime provider connections, billing, and memory stay owner-scoped.

## Configuration and lifecycle

Computer fleets require `COMPUTERS_CONTROL_PLANE_ID` whenever `COMPUTERS_FLEET`
is `incus` or `docker`. Omit the selector and fleet settings when no fleet is attached;
`disabled`, blank and unknown selections are invalid. PostHog
`enable-macro-computers` remains the only product rollout gate.
Read the stable identity from Doppler in deployed environments; local stacks
explicitly set `local-<instance>`. Distinct control planes sharing a host
must use distinct identities; replicas of one control plane share an identity.

An enabled fleet also requires `COMPUTERS_IMAGE`, `COMPUTERS_AGENT_IMAGE`, `COMPUTERS_HOST_NAME`,
`COMPUTERS_HOST_RESERVE_GB`, and `COMPUTERS_OVERSELL_FACTOR`. Docker additionally
requires `COMPUTERS_DOCKER_MEMORY_GB`, network and enrollment directory. Incus
requires its endpoint and mTLS material, `COMPUTERS_INCUS_PROFILE`,
`COMPUTERS_INCUS_STORAGE_POOL`, `COMPUTERS_INCUS_REQUEST_TIMEOUT_SECS`,
`COMPUTERS_INCUS_CONNECT_TIMEOUT_SECS`, `COMPUTERS_INCUS_OPERATION_WAIT_SECS`,
`COMPUTERS_INCUS_OPERATION_WAITS`, `COMPUTERS_INCUS_STATE_CHANGE_TIMEOUT_SECS`,
and `COMPUTERS_INCUS_SHUTDOWN_GRACE_SECS`. Missing values fail startup with the
variable name; fleet-specific values are required only for that fleet.
Local orchestration supplies every value explicitly for each fleet; see
[required variables and local values](../../docs/development/running-locally.md#macro-computers).

`AI_EDITING_MODE` (`off`, `mechanical`, `full`; unset is `full`) is read
first in `run()` in `lib.rs`; a value that names no state stops startup. It decides
which AI editing worker tools every toolset offers, what the public MCP
instructions name, and what `ExecuteCode` says about markdown edits
(`ai_tools::editing_mode`). Amalgament sets it from settings `ai_editing`.

All feature configs read the same harness `APP_SECRETS_JSON`; the harness
Doppler validation binary validates each config. Stable public origins resolve
once at startup through `macro_service_urls`: `McpPublicUrl` preserves the
`mcp-server[-dev].macro.com` OAuth identity, `CognitionPublicUrl` preserves
`document-cognition[-dev].macro.com` integration callbacks, and `AppServiceUrl`
supplies browser links and preview form origin. Preview control accepts the
`PreviewGatewayUrl` host (plus app/loopback hosts locally). Use process-level
`OVERRIDE_*` values for local instances; each computer enrollment carries a
typed `Deployment` resolved from this process's `macro_service_urls` values
(`computers::ServiceDeployment`) when it is issued. The shared gateway preserves the public
hostnames and internally rewrites cognition paths. `PREVIEW_DOMAIN` and
`PREVIEW_SSH_HOST` remain infrastructure-generated Doppler settings. Legacy
`MCP_PUBLIC_URL`, `MCP_CLIENT_PUBLIC_URL`, `PREVIEW_APP_ORIGIN`, and
`PREVIEW_CONTROL_HOSTS` values are retained only for old-image rollback; new
code does not read them. `POSTHOG_API_KEY` and `POSTHOG_HOST` drive
feature flags only (every server analytics event, routine and integration
ones included, uses `POSTHOG_CAPTURE_API_KEY`, see `src/server_analytics.rs`);
when the key is unset, flags are off and routine template publishing, reads,
and activation are disabled. Scheduling wires the per-user `enable-routine-sharing` PostHog gate;
owner unsharing and already activated routines remain available.
`AUTHENTICATION_SERVICE_SECRET_KEY` is required in harness, cognition, and
scheduling configs regardless of billing flags. It is a Secrets Manager name
in deployed configs and a direct key locally. Resolve it for the harness, cognition, and
scheduling configs before building authentication service clients; the task
role must allow reading its ARN.
In deployed configs, `DOCUMENT_STORAGE_SERVICE_CLOUDFRONT_SIGNER_PRIVATE_KEY`
is cognition's Secrets Manager reference; AI tools resolve the separate
`DOCUMENT_STORAGE_SERVICE_CLOUDFRONT_SIGNER_PRIVATE_KEY_SECRET_NAME` reference.

`CONNECTIONS_PROVIDER` (`pipedream` when unset, or `composio`) picks who holds
users' app grants for both the cognition routes and the session egress; set
it the same in both configs. `composio` needs `COMPOSIO_API_KEY_SECRET_NAME`
(the Secrets Manager name in dev and prod, the key itself locally) and fails
startup without it; see `crates/pipedream_mcp`.

Right after the pool connects, `run()` in `lib.rs` loads every AI price
(`ai_usage::load_prices`, failing startup on error) and spawns its refresh,
then installs the model catalog's gateway routes and its daily refresh
(`src/model_catalog.rs`). Until prices load, every AI call is refused; a
gateway call runs only on a catalog route. The same module publishes the
Vercel allowlist to the model pickers every minute; `GET /chat/models`
(`src/cognition/api/chat_models.rs`) serves it to the web chat picker,
empty while the Vercel switch is off.

The binary allocates with mimalloc (`#[global_allocator]` in `src/main.rs`):
glibc malloc kept freed memory resident as fragmentation under this
workload. Tests and the library keep the system allocator, so the allocator
stays in `main.rs` while everything else lives in `src/lib.rs`.

`AGENT_SESSION_IDLE_TIMEOUT_SECS` (default 900, so no Doppler key) is how long
a session's command worker waits before it releases a quiet session from
memory and exits; lower it only to exercise the release end to end. Values
below 30 fail startup.

The shared Postgres pool defaults to 30 connections (`DATABASE_MAX_CONNECTIONS`).
Computer lifecycle observations use one additional dedicated lock connection per
replica. Serialize connect/disconnect effects by harness across replicas and check
durable live connections before emitting a disconnect, so an old socket cannot
mark its replacement offline. Keep this lock pool separate from repository pools
to avoid exhausting the connections needed inside the guarded operation.
Routine dispatch waits for the shared HTTP listener and calls its loopback
address, avoiding an ALB/self-startup race. Shutdown stops scheduling intake and
cognition workers before draining sessions and pending publishes. Preview
listener failure shuts down the process so ECS can replace the task.

## Gotchas

- Do-not-contact for connected-app tools: `run()` in `lib.rs` installs crm's gate
  once (`contact_gate::install`); session egress checks it
  (`EgressSendCheck`) and chat's connectors, connected apps and servers a
  person added alike, are always wrapped in `ContactChecked`, metered or
  not. Not installed, send-like calls are refused.

- Keep computer domain IDs, harness IDs, and Incus resource names typed in `computers.rs`; unwrap only when calling the existing harness registry or SQL boundary.

- Keep two tasks and rolling replacements in both environments. Preview
  control uses shared Postgres state. SSH claims a tunnel owner; browser HTTP/WS
  forwards directly to that owner. Keep preview security-group self-ingress on
  TCP 8111 so peers can connect; live SSH handles remain local to each process.
- Two managed bots run on different runtimes: `@coder` (`HARNESS_BOT_ID`) in a
  Daytona sandbox, `@macro-new`/`@macro` (`INMEM_BOT_ID`) on the in-process ACP
  runtime — check which one a bug report is about before debugging containers.

- Outside actions: `main.rs` builds one meter (`src/outside_actions.rs`) and
  hands it to egress and chat, and installs it for native tools
  (`ai_toolset::outside::install`); with outside actions off it calls
  `ai_toolset::outside::declare_unmetered` instead. Moving tool dispatch or
  agent loops to another process means doing one of the two there too, or
  agents' and unattended outside actions are refused there.
- Whether an outside action is self-only (allowed a few times a day before a
  purchase) is decided only by `ai_toolset::outside::reach`, from the tool
  and the arguments that run. Add a tool to its allowlist there, with a test;
  never mark a call self-only anywhere else.
- Analytics record the tool name, outcome, duration, and client headers only;
  never add tool arguments or results to them.
- Public MCP tool calls run for the `ToolCaller` the bearer middleware
  (`mcp_auth_proxy`) attached, and a call without one is refused: `Agent` (a
  Macro API token's signed `agent_id`, which egress mints from the session's
  `agent_session.bot_id`) writes as that agent, under the bot's own name (read
  per call, so its document edits label their live cursors with it);
  `McpClient` (OAuth) writes as the Macro bot labelled with the client's name
  (shown as the author); `ApiKey` writes as the Macro bot. Public `ExecuteCode`
  builds its context per call from the caller and signs the same attribution
  into its SDK token: the agent, or the Macro bot plus the client name as
  `agent_via`. The OAuth broker signs the same Macro bot attribution into the
  tokens it issues for the ChatGPT MCP Worker's resource
  (`McpChatgptServiceUrl`; `public_mcp/macro_api_tokens.rs`). Never read a bot
  id or client name from the request itself.
- The public MCP server is stateless, so tool calls carry no `clientInfo`; the
  client is identified per call by its `User-Agent` / `x-anthropic-client`
  headers and per session by `$mcp_initialize`.

Local MCP uses both configured egress addresses in the in-process catalog;
the public MCP transport permits its typed service hostname as well as its
public hostname. Internal MCP also permits the configured local computer egress
bridge hostname, preserving Host validation for other origins.

## Related

- Rules: `.agents/rules/rust/architecture.md`, `.agents/rules/config-and-service-urls.md`

- Code-mode credentials create durable per-invocation agent correlation; the final merged HTTP router validates incoming attribution before handlers.

- `harness_bindings.rs` resolves runtime routing through the harness, bot assignment, and session lookup ports; each owning crate reads its own table.

Hosted computer Claude account requests require the operator-derived
`FleetAttachment` after the existing rollout and Manage authorization (on a
computer, the team's owner and admins); no
attachment answers typed 503 before any command. macrod ingress keeps its
existing authorization.
Authentication checks the owning hosted host heartbeat per request, so its
attachment observation can briefly differ from this service's operator presence.
