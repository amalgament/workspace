# agent_harness

## What it is

Part of agent sessions: orchestrates sandboxed coding-agent sessions end to
end — provisioning containers, speaking to each coding-agent runtime
(Cursor, Codex), routing triggers to a session, and relaying ACP traffic
between the sandbox and the rest of the product.

## Start here

- `src/domain/service.rs` + `src/domain/ports.rs`: the harness service and
  the ports every runtime/container provider implements.
- `src/domain/model/coding_preferences/`: workflows injected into coding
  sessions (create-tasks, open-pull-requests). Task mentions use the lexical
  `<m-document-mention>` chip.
- `src/domain/codex.rs`: per-runtime session setup.
- `src/outbound/sidecar.rs` + `sidecar_pump.rs`: the container sidecar
  transport that speaks `agent_runtime_protocol`.
- `src/outbound/containers.rs` / `managed_containers.rs`: container
  provisioning.
- `src/outbound/agent37/`: the agent37 sandbox provider, laid out like
  `src/outbound/daytona/`. Every instance is created locked to an
  address-only allow list (`AGENT37_EGRESS_ADDRESSES`; a name would turn DNS
  on inside the sandbox) and the stored policy is read back before anything
  runs in it. Each boot writes a hosts entry for the egress host; the repo is
  cloned into `/workspace/repo`, which `ContainerManager::sandbox_workspace`
  hands the session as its working folder.
  `LIVE_CHECKS.md` there lists what still needs a real account.
  A warm pool (`outbound/agent37/pool.rs`, `AGENT37_POOL_RUNNING` and
  `AGENT37_POOL_STOPPED`, both 0 by default) keeps ready instances tagged
  `amalgament.pool` and no session label, so the reaper, sweepers, billing
  and recovery never touch them; their time is platform cost. A spawn at the
  default size claims one (relabel, store the session's environment with a
  PATCH, then start: agent37 applies a stored environment only on a start)
  and the refill loop replaces it. A miss or another size creates as before.
- `runner/`: the opencode runner image, a slim Debian with opencode pinned
  by version and npm sha1 (2.3.2) behind the ACP sidecar, and nothing else.
  The harness gives each runner its whole opencode config as
  `OPENCODE_CONFIG_CONTENT`, generated from the model catalog
  (`agent_inmem::domain::opencode::runner_config`); `opencode.runner.json`
  is the same fixed setup for the spike (a test keeps the two equal): every
  opencode tool denied but `macro_*` and `question` (v2 `permissions`, last
  match wins), the `macro_internal` server and the workspace server `macro`
  (`/mcp-macro`, sent `x-amalgament-catalog: runner` so the egress lists the
  short runner catalog: apps, dashboards, code projects, team memory and a
  few lookups), both with `codemode: false` (opencode otherwise wraps every
  MCP tool in its own `execute`), the title agent off. `opencode-session.sh`
  warms both servers before opencode starts, and exits 75 (retriable)
  without starting it when either never lists its tools. `opencode.sandbox.json` (shape b) also allows its shell and file
  tools. `opencode-session.sh` reads the egress URL and session token from
  `/run/amalgament/session.env` when a claim wrote one, else from the
  instance environment (`MACRO_EGRESS_URL`, `MACRO_SESSION_TOKEN`).
  opencode's own store (`XDG_DATA_HOME`, `XDG_STATE_HOME`) is under
  `/workspace/.runner`, on the instance's disk, so a runner stopped for
  idleness starts again with its conversation. `stage.sh <dir> --production`
  stages the production image (no spike tools); without the flag it adds the
  spike's fakes. `runner/spike/` holds the fake `/model/v1`, the fake egress
  MCP, the ACP driver and the agent37 claim timing script.
- `src/domain/ai_runtime.rs`: `RuntimeSetting` (the host's
  `AI_RUNTIME_DEFAULT` and `AI_RUNTIME_OPENCODE_OWNERS`, asked first, for
  deployments with no PostHog flag key), the `ai-runtime` PostHog flag
  (`inmem` | `opencode`, default `inmem`) and `route_turn`, which claims the runner,
  retries once, then falls back to agent_inmem with a log line. Wired at
  attach in `agent_harness_service::containers` (`opencode_runtime.rs`).
- `src/outbound/agent37/manager.rs` `with_runner`: a manager whose instances
  are opencode runners (`Agent37Settings::for_runner`: the runner template,
  no warm pool): they boot the runner's sidecar instead of cloning, carry the
  generated config, are created at the runner shape (`RUNNER_SHAPES`, `2x4`
  or `1x1`) and stop after the runner's own idle timeout. Billing, the policy
  lock, sweeps and recovery are a sandbox's.
- `src/domain/sandbox_sweep.rs`: the port a provider implements to delete
  sandboxes whose session is gone. Only agent37 has anything to sweep.
- `src/domain/sandbox_billing.rs`: sandbox machine time paid from the session
  owner's prepaid credits, on the same platform holds as AI (owner decision
  2026-11-19). `SandboxMeter` holds a 10-minute slice before a sandbox is
  created or started (refused: not billable, no credit, platform down), the
  next slice 2 minutes before the held time runs out, and settles the whole
  minutes billed at every stop, never more than was held. A start first
  closes a stretch the session left open (a restart). The reconcile job
  closes stretches unseen for 10 minutes on their last heartbeat, stopping
  any sandbox still running. agent37 applies it in
  `outbound/agent37/billing.rs` (with `stops.rs`): a refused slice stops the
  instance (never deletes it), and a running instance with no open stretch
  on two reconcile passes is stopped with the `sandbox_running_unfunded`
  error alert. No credit is `HarnessError::OutOfCredits`. Owner decision,
  2026-11-19, limit cut to 1 day 2026-12-02: the same pass deletes a
  stopped instance idle a day (`STOPPED_DISK_IDLE_LIMIT`) only when
  `work_state.sh`, run before each idle or out-of-credit stop, found its
  work saved back (no uncommitted or
  untracked change, no stash, every local branch pushed to its upstream, no
  commit outside a branch); unsaved or unread work is kept, logged with its
  age, and alerts `sandbox_stopped_kept` past 30 days. Files outside
  `/workspace/repo` and gitignored files are not checked and are lost on
  delete; `container/SYSTEM.md` keeps all work in the repository. `AGENT37_STOPPED_DISK_DELETE=false` only alerts. The port's
  implementation is `agent_harness_service::sandbox_billing`.
- `src/outbound/agent37/workspace_archive.rs` (owner rule, 2026-12-02: a
  sandbox bills only while someone is using it): an idle coding sandbox is
  not stopped but saved and deleted. `workspace_save.sh` packs the
  repository with its `.git`, opencode's data (`~/.local/share/opencode`,
  `~/.local/state/opencode`) and `~/.gitconfig` (gitignored files are
  lost), the harness reads it out in 256 KiB pieces over exec (agent37 cuts an
  answer at about 512 KB; a cut one is an error) and
  stores it through the `WorkspaceArchives` port (the service's S3 adapter:
  `agent-sessions/<session>/workspace.tar.gz` in the session changes
  bucket), then deletes the instance. A save that fails, a workspace over
  256 MiB packed, or a store that refuses stops the instance as before. A
  resume that finds no instance but an archive answers
  `HarnessError::SandboxArchived`; `reconnect` (`service/deliver.rs`) then
  mints a fresh egress token and calls `ContainerManager::restore`, which
  creates an instance (never pooled), uploads the archive in 512 KiB base64
  writes, unpacks it before the readiness recipe (which then clones
  nothing) and drops the archive once the sandbox is up; opencode resumes
  the same session. A found instance's resume and every teardown drop a
  leftover archive, so an archive exists only while no instance holds the
  session's state. Runners are deleted when idle and never archived.
- `src/outbound/cursor/manager.rs`: compose Cursor sessions, including public
  prompt-image fetching through the `cursor_cloud_agents` image-fetcher port.
- `src/domain/trigger_router.rs`: routes an incoming trigger to a session.
- `src/domain/runtime_closed.rs`: the turn observer that hands a runtime's
  `_session/closed` (a deliberate close, never a disconnect) to auto-archive.
- `src/inbound/kafka.rs`: trigger ingestion.
- `src/domain/mode_choice.rs` + `src/inbound/mode_choice.rs`: the agent
  composer's Auto mode, `POST /agent-mode-choice`, which asks the shared Jev provider
  (`jev`) whether a prompt goes to a chat or a coding agent.

## Scope

- Owns: session lifecycle orchestration, container provisioning, runtime
  selection, MCP/tool-approval wiring for sandboxed sessions.
- Not here: session state/persistence → `agent_session`; credential
  stamping for sandbox egress → `agent_egress`; the ACP wire protocol →
  `agent_runtime_protocol`.

## Boundaries

- Depends on: `agent_session`, `agent_egress`, `agent_runtime_protocol`,
  `agent_trigger`, `ai_billing`, `jev`.
- Used by: `agent_harness_service` (its sole host).

## Recipes

- Add a new runtime: `src/domain/<runtime>.rs` (session setup) →
  `src/outbound/<runtime>.rs` (adapter) → `src/domain/service.rs` (dispatch)
  → `src/inbound/capability_discovery.rs` if it needs discovery.
- Add a trigger source: `crates/agent_trigger` (context) →
  `src/domain/trigger_router.rs` → `src/inbound/kafka.rs`.

External runtimes receive the session's configured MCP selection when binding,
including enabled owner connections and custom servers under `OwnerConnections`.
Under `Selected`, an overlaid app (`pipedream_mcp` `mcp_overlays`) the owner
authorized natively is advertised as that custom server instead of its slug;
an app connected that way also satisfies the `app.connected` resume check.
Use `external_mcp_servers` to preserve the host-reachable egress URL override.

`EgressProvisioner::with_shared_servers` also advertises the custom servers
teammates shared with the owner (not hidden, and only under
`OwnerConnections`) on the proxy's shared route, under a name that says they
are shared. Advertising grants nothing; the proxy's share gate decides each
call.

External chat replies use `domain/service/external_replies.rs` and the
`agent_external_replies` journal. Macrod sends the triggering message ID as the
control action ID; the harness joins that completion to its authorized reply
origin, regardless of arrival order. Recovery reads terminal results from the
original durable action history when an observer callback was lost, including
turns hidden by a later session load, and retries message updates
without re-prompting. Keep deduplication inside the serialized command worker.
Remember successful announcements. After 24 hours, recover replies without a
persisted completion at most hourly, preserving late answers after lost callbacks.
Persisted completions bypass this backoff; direct completion handling is immediate.

External runtimes pass container preflight without a managed provider; only
managed runtimes require provider account setup.

Prompts to an external runtime pass `authorize_runtime` when accepted and
`runtime_refusal` again when they dispatch, so a prompt queued before access was
removed never runs: `RuntimeAccessFacts::may_run` requires a coding agent's
prompter to have access and a resident's (a bound non-coding agent's) owner to
have access (`agent_owner_can_run` in SQL), so removing access shuts a resident
down without touching its binding. A turn nobody prompted runs on the agent
owner's access. A refused prompt fails its conversation turn, publishes
`command_rejected` with code `no_runtime_access`, and posts the reason into the
conversation it came from as a `ReplyOutcome::Refused` reply under an id derived
from the action, so redelivery finds the same message. The session API answers
it with a 403 whose JSON `code` is `no_runtime_access`.

External runtimes bind sessions lazily. On each dial `RuntimeRegistry` has the
connection run `initialize` (shared with every session through its handshake)
and ACP `session/list`, and `AgentHarnessService::reattach_live_sessions` runs
`HarnessCommand::Reattach` for the listed sessions bound to that harness,
restoring each (`session/load` or `session/resume`) without a prompt, then
dispatching whatever its durable queue still holds when no turn is running;
attached, archived and managed sessions are skipped. A dial always restores sessions
with a command in flight here, an unfinished turn (`has_unfinished_turn`: open, or
open when the session disconnected, from `agent_session.turn_interrupted`), or a
durable queue, however many; it fills the rest of `MAX_EAGER_PER_DIAL` (50) with
sessions active in the last hour (`modified_at`, or the listing's `updatedAt`),
most recent first. Recent sessions beyond the cap, and idle ones, bind on their
next prompt or delivery (`service/reattach.rs`). Every dial on a replica shares `REATTACH_CONCURRENCY`
permits, each held until the session's `session/load` or `session/resume`
finishes; a harness dialing again stops its previous dial from starting more.
Permanent errors are not retried; others are, with jittered backoff, while the
runtime stays connected. A session whose load keeps failing stays disconnected
with its turn unfinished, so every dial tries it again (three attempts, under a
permit). The `agent.runtime.reattach` span counts eager, lazy, capped (recent but
left lazy by the cap), required (restored past any cap), dormant, skipped,
failed and abandoned sessions and retries. macrod's herdr-acp lists
native sessions whose Herdr agent still runs, each with `updatedAt` from its
transcript's last write, so a session worked on in its Herdr pane within the
hour is restored at dial time.

`HarnessBindings::sessions_on_harness` resolves a dial's listed sessions in one
query: archived ones are dropped, and dormant ones (`ListedSessions::dormant`:
no `modified_at` or log activity for `DORMANT_AFTER`, 7 days, never the
listing's `updatedAt`, and no unfinished or interrupted turn, queued prompt,
pending tool approval, undelivered notification or current conversation) are
only counted. A dial does no per-session work for them and nothing is stored;
their next prompt or delivery reconnects them like any lazy session. Dormancy
is invisible to users. A per-runtime cap on live sessions counts
`ListedSessions::live` only.

Each session's commands run one at a time on its command worker
(`service/queue.rs`). A `SessionStopped` (the runtime died, or the turn
watchdog closed a stuck one) fails the in-flight turn and then, when the
durable queue still holds messages, dispatches the next one
(`recover_queue_after_stop`), which reconnects the session through
`deliver`; a conversation message still goes through its journal's claim.
At most `MAX_STOP_RECOVERIES` (2) stops in a row redispatch; a turn ending
resets the count. After `WORKER_IDLE_TIMEOUT` with nothing queued, the
worker tries to release its session (`service/idle.rs`) and exits only when
nothing is left to free (`IdleRelease::holds_nothing`: released, or another
runtime's session, such as Cursor, a sandboxed coder or an external (macrod)
runtime, whose queue copy and `hydrated` mark are forgotten too); a session
still held keeps its worker, which tries again.
A try that replayed the log and kept the session, or failed, pushes the next
one out to twice, four times, then every sixteen times the timeout
(`idle_wait`, `IdleRelease::backs_off`), because each such try replays the
whole log; a try that found work open (a running turn, a busy actor) does not,
so the session is tried again at the plain timeout. The PostHog kill switch
`disable-agent-idle-release-retry` (`IDLE_RELEASE_NO_RETRY_FLAG`, read for the
session's owner) turns retries off: the worker tries once and exits. A worker also exits with
the session it deletes. Both remove its map entry through `retire_worker`;
commands are sent under the same entry lock, so one racing the exit either
keeps the worker or starts a new one. A try silently releases a quiet session
(nothing admitted in `busy`, empty queue, no notification batch) whose runtime
says the release is lossless (`ContainerManager::idle_release_is_lossless`:
the in-process manager compares its live state with what the log rebuilds). A
session whose row is gone has nothing left to keep and is released. An in-process
session's actor attached here goes through
`AgentSessionService::release_session`, never `close_session`: no
`disconnected` frame, no `SessionStopped`, no lifecycle event or webhook, its
claim given back under its own fence. Then `ContainerManager::release_idle`
drops this process's runtime state, and the queue copy and `hydrated` mark are
forgotten. The next command finds no actor and resumes from the log. Unclaimed
warm sessions never get a worker, so they stay warm until
`reap_warm_sessions` expires and deletes them. The `agent.session.idle_release`
span's `outcome` names where a release stopped.

Durable system events use the `agent_session` outbox, distinct from the user
push notifications planned in `domain/notifications.rs`. The serialized session
worker drains waking batches after a turn; quiet batches join a real prompt.
Recovery reconciles the original action before rebinding/retrying, preserves
prompter authority, and waits for a running invocation instead of re-prompting.
Attach notifications before claiming the conversation journal, so a recovered
running batch leaves the next real message queued. Recovery retains one drain
future per session and waits at most two seconds per sweep; lease renewals and
other sessions continue after a slow drain or an individual renewal error.
Keep duplicate-completion suppression bounded to recent actions.
Advance the bounded discovery cursor even when a session is busy or unreachable;
wrap after its final page so those sessions cannot starve later ones.
Reconcile active leases against terminal log evidence too: an observer can miss a
completion during takeover. Previously bound quiet attempts reconcile before new
wakes; interrupted quiet batches return to the next real prompt.

`RuntimeRegistry::computer_control` forwards typed computer commands to the
local live connection, returning `None` when another replica owns it. The
service composition owns cross-replica carriage and request deadlines.

Each dial costs a replica a handshake, `session/list` and a reattach, so
`inbound/runtime_gateway.rs` gives every authenticated harness a per-replica,
in-memory `DialBudget` (6 dials a minute, as a burst or one every 10 s) and
refuses the rest before the upgrade with `429` and `Retry-After`. Refusals warn
and set `agent.runtime.dial_outcome:rate_limited` on the `agent.runtime.dial`
span. macrod treats a 429 as retryable on its own exponential backoff
(1 s doubling to 30 s) and does not read `Retry-After`.

Harness presence is per connection, because a runtime's redial can land on a
different replica than the socket it replaced, and a stalled replica can notice
that socket's end long after. `RuntimeRegistry` mints a `RuntimeConnectionId` per
dial and reports it to `HarnessPresence`; a close removes only its own row, and
each replica renews the leases of what it holds, so a crash reads offline within
the lease. To debug a harness in Datadog, search `@harness:<id>` for
`@telemetry_event:(harness_runtime_connected OR harness_runtime_disconnected OR
harness_runtime_lease_restored)`: each carries `connection` and `replica`, and a
disconnect's `other_live_connections` above 0 is a stale close that changed nothing.

Only directly authenticated users with edit access may answer ACP permissions or
elicitations (`agent_session::ControlEvent::authorized`). Agent runs may deny or
cancel held tool calls, but cannot approve or approve and remember them; the
HTTP boundary refuses any program (`macro_authorization::is_program_run`:
agent or routine attribution, or the execution header).

A sandboxed coder session works on what it is opened with
(`warm.rs`, `open.rs`): a GitHub repository the owner reaches (`repoUrl`, as
for Cursor), else a code project of the owner's team (`repoUrl =
code-project:<id>`, checked through the `CodeProjectWorkspaces` port, or the
team's only project when none is named), else an empty folder. It never uses
a deployment default repository. An empty folder is spawned with
`SandboxEgress.clones_workspace = false`, which writes
`MACRO_WORKSPACE_CLONE=0` and makes `ensure_ready.sh` run `git init` instead
of a clone; every other sandbox's environment is unchanged. The session's
instructions say only what the folder holds and how to keep work
(`model/coder_workspace.rs`). The learning loop (read AGENTS.md, skills and
memory first; leave AGENTS.md and team skills current) and the app rules live
in `container/SYSTEM.md` and nowhere else: it is baked into the image, so a
change reaches sandboxes when the image and the agent37 template are rebuilt.
Opening and prompting the coder stays
staff-only unless the composition root calls `with_sandboxed_coder_open(true)`,
which it does only where a sandbox provider runs for it (agent37, or local
Docker).

## Checks

- `cargo nextest run -p agent_harness --lib --test-threads=2` (`SQLX_OFFLINE`
  unset). Use CI's process isolation for the full database-backed suite so each
  test has its own process and runtime. Plain `cargo test -p agent_harness`
  runs them in one process: test database setup then times out
  (`PoolTimedOut`) and the run can hang. `.config/nextest.toml` holds the
  crate to two tests at a time and kills a test after five minutes.

## Gotchas

- opencode 2.3.2 lists its whole bundled Anthropic catalog in its `model`
  config option (and adds `mode` build/plan and coding slash commands),
  whatever the config says, its provider `whitelist` included; the bridge
  (`agent_inmem::domain::opencode::bridge`) replaces them with ours and
  refuses any other model. Its `question` tool asks over ACP `elicitation/create` (form mode,
  `q<N>` with a `q<N>_custom` "Other" box), which the session holds like
  `AskUser`'s.

- opencode 2.3.2 lists each configured MCP server once, at boot: a prompt
  waits at most 2 s for a server still connecting, and three failed
  listings within about a second drop the server for the life of the
  process (the model then has only `question` and `skill`).
  `opencode-session.sh` lists both servers before starting it, so
  opencode's own listing finds the egress warm, and refuses to start
  (exit 75) when one never answers: a runner never reports ready without
  its workspace tools. `spike/run_native.sh`
  reproduces both cases (`COLD_LIST_MS`, `LIST_FAILURES`, and
  `SESSION_WRAPPER=1` for the fix).

- The runner config names the server URL as `{env:EGRESS_URL}`, so
  `opencode-session.sh` must export `EGRESS_URL` on every path. A production
  runner has no session file, only `MACRO_EGRESS_URL`; unexported, opencode
  logs `Invalid MCP server URL: /mcp/internal` and the model has only
  `question` and `skill`, while the warm-up and the model route still work.
  `spike/run_native.sh` with `PROD_ENV=1 SESSION_WRAPPER=1` runs that path.

- opencode 2.x has no `acp --cwd`: given it, it prints its help and exits 0.
  The sidecar's `ACP_HARNESS_ARGS` (set to `acp` in the runner image)
  replaces the default `acp --cwd <workspace>`, and the harness always runs
  in the workspace folder. Leave it unset for the sandbox image's older
  opencode.

- A sandbox's model access is `AnthropicApiKey` (`outbound/daytona/types.rs`):
  a direct key, or `metered_egress()`, which gives opencode
  `ANTHROPIC_BASE_URL=<egress>/model/v1` and the session egress token as
  `ANTHROPIC_API_KEY` (no vendor key). `container/opencode.json` reads
  `{env:ANTHROPIC_BASE_URL}` into the `anthropic` provider's `baseURL`, so
  every sandbox env sets it (direct: Anthropic's own base).
- A sandboxed coder works on direct tools, with no code mode (owner
  decision, 2026-11-27): its `macro` server lists the direct starter set,
  its own core (lookups, skills, team memory, apps and the code-project
  tools) and the meta-tools `SearchTools`, `DescribeTool` and `CallTool`
  (`agent_egress::domain::sandbox_tools`, picked from its token's origin,
  no header), and `macro_internal` neither lists nor runs `ExecuteCode`,
  `DescribeCodeTools` or `ReadCodeDocs` for its token. It is handed no
  connected-app servers
  (`EgressProvisioner::with_managed_sandbox_apps_through_connections`, in
  `provision` and `restore`): each app's full listing went into its prompt.
  It reaches connected apps through the connection tools
  (`DescribeConnection`, `ReadConnection`, `CallConnection`) behind
  `SearchTools`. The owner's custom MCP servers and the ones teammates
  shared with them are still handed to it as their own servers, under the
  egress's custom-server, share-gate and outward-card rules.
  `container/SYSTEM.md` tells it so. SYSTEM.md ships in the image, so a change to it reaches
  sandboxes only after the image and the agent37 coder template are rebuilt.

- A session's first prompt carries static files from the mentioning message
  and the rest of its thread (mention first, then root and replies), capped
  at 8 and deduped by file id; follow-ups carry only their own files.
  Background channel messages are not attached. `trigger_router` fills each
  context attachment's `url` from `StaticFileLinks`, and `<m-agent-context>`
  lists them per message; ACP `resource_link`s are what vision models fetch.
- Every composed prompt's `<m-agent-context>` opens with `<you>`, the
  session bot's name and handle, so the agent can tell a message naming it
  from one naming someone else.
- Every composed prompt's `<m-agent-context>` states `<current_time>` in the
  time zone the sender's device sent with the prompt (`timeZone` on a
  control prompt, `promptTimeZone` on a create), else the sender's (else
  owner's) primary calendar time zone via the `UserTimeZones` port, else
  UTC. Models have no other source for the date, so never drop it from a
  composition path. A prompt that reaches a session from a channel carries
  no device zone.

## Related

- Rules: `.agents/rules/rust/architecture.md`, `.agents/rules/rust/security.md`
