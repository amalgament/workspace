# workspace_workers

## What it is

Part of built things: the worker workspace item. A worker is server code
the AI writes for a person, stored as a versioned JavaScript module
(`export async function main({ input, worker })`) plus a manifest of the
database tables it reads and writes. It stores code, never the records it
reads. Customers see it as part of an App ("runs on its own"); "worker" is
the internal name.

## How it works

The item mirrors `workspace_apps`: `worker_entities` points at the current
row in `worker_versions`, an edit only lands from the current version (stale
edits answer 409), and every read checks the `entity_access` receipt
(`WorkerAccessLevelExtractor`) plus the team rule. Saving checks the manifest
against what the saver can open (the apps' `AppData` port).

A run (`WorkerRunService::run`) acts as one person (`RunAs`):

- `Caller`: the person asking. They must be on the worker's team and have
  written the current version or allowed its manifest
  (`POST /workers/{id}/consent`); otherwise 403 `undeclared`, before the
  meter.
- `UnattendedCaller`: the person asking through any credential other than
  their own signed-in session (an API key, an SDK or MCP token, an agent, an
  internal service). Like a routine, only the exact version they approved to
  run unattended runs (403 `undeclared` otherwise, before the meter), and a
  support seat never runs this way. `POST /workers/{id}/runs` picks
  `Caller` only for `CredentialOrigin::Session` with no agent.
- `RoutineOwner`: a routine's owner, only on the exact version they approved
  to run unattended (`consent` with `unattended: true`, stored as
  `worker_consents.approved_version`). Writing a version never approves it,
  since the AI writes as its person, so every new version waits for a new
  approval. Consent and approval only come from a person's own signed-in
  session (`CredentialOrigin::Session`, no agent).
- `WebhookOwner`: the person who turned on the worker's inbound webhook,
  checked exactly as a routine's owner (exact-version unattended approval,
  never a support seat; refusals stored as runs).

The inbound webhook (`domain/webhook`, `worker_webhooks`): one live per
worker, managed only from a person's own session by the worker's owner or
the team's owners and admins (`/workers/{id}/webhook`, `/rotate`); no AI tool
turns one on or sees its token (`ReadWorker` says only `webhookEnabled`).
The token (`mwkh_` + 32 random bytes, base64url) is shown once and stored
as its SHA-256; status shows a separate random 8-character display id,
never token characters. Rotating replaces token and display id in place;
turning off revokes. `POST /workers/hooks/{token}` (public listener)
checks, in order: body cap (256 KiB, before reading more), content type
(JSON, form, text), token (unknown, rotated, off and malformed answer one
404), 60 calls a minute per webhook (one conditional statement on the row;
a call past it writes nothing, and every record below was counted, which
caps records per minute too), team switch, the owner's approval of the
current version, the owner can still run it (`check_routine`). A refusal
stores a body-less record (hash, size). A taken call is stored with its
body and headers in `worker_webhook_deliveries`, queued, holding its
idempotency key (`Idempotency-Key`, `X-Request-Id`, `X-Event-Id`, else the
body within ten minutes), before the 202 with its run id; a repeat answers
the holder's run id, stores no body and starts nothing. A retry within the
dedupe window gets the original run id even when that run was refused by
the run limits or the meter: the refusal is in the run record, and the
call's record says it was accepted. The run starts at once on the host
that took the call, or from the queue's pump (`due`, every 15 s in the
harness), so a host that stops loses nothing; a host holds a starting run
for `RUN_LEASE`, then another takes it over, and a run that already started
is never started twice. A run that cannot start yet (busy, platform
unavailable) goes back in the queue, backing off 30 s doubling to 5 min,
for up to `DEFERRAL_WINDOW` (1 hour); then the call gives up and lets its
key go, so the sender's retry runs. The run uses `RunTrigger::Webhook`
(5 minutes) and `input` {method, headers (lowercase, cookie dropped),
rawBody, body, receivedAt}; the run record keeps only {method,
contentType, size, bodySha256, receivedAt}, and the call's body and
headers are dropped once its run started or gave up. Records go after 7
days (the workers sweep). `insert_delivery` is the one place a body is
written, the seam for sealing it. Logs hold ids, status, size, content
type and time only; the `{token}` route name keeps the token out of
request traces. Post-launch, not built: a per-webhook share of the team's
run limits, so one noisy sender cannot take every slot.

Every worker belongs to a team (a person on no team cannot create or run
one), so the team's switch can always stop it, and it reaches only that
team's databases: a manifest naming a database whose owner is not on the
team is refused on save, and every row call checks it again.

Before anything starts, in order: a support seat (`amalgament_staff_seat`)
may test-run as itself but never runs unattended (a client member approves
the version instead); a paused team (`worker_team_controls`) runs nothing; a run
started by another run's writes goes no deeper than `MAX_DEPTH`; the limits
(`PgRunRepo::admit`, counted under a per-team advisory lock: 2 running per
team, 120 runs an hour and 600 minutes a day per team, 60 runs an hour per
worker); then the meter (`WorkerRunMeter::admit`). Each refusal is stored as
a run with status `refused` (an unattended run with no credit: `skipped`),
with a plain reason and never the numbers. The meter's charge id is stored
before the code starts, `finish` settles it with `ran` = the sandbox
started, and `sweep` settles what a crash left open, ends runs whose host
stopped, and drops run contents after `RETENTION` (30 days). A host without
a real meter wires `RefuseEveryRun`, so nothing runs.

The program runs in code execution's Deno sandbox (`WorkerSandbox`), on an
`ExecutionService` of its own (never the code-mode slots), 30 s for people
and 5 min for schedules and events (`RunProfile`). Its only network
destination is this host's private worker-run address, so it cannot reach
any other Macro route, public webhooks included. Its token
(`ProcessRunTokens`) is HS256 under a random per-process key with kid and
issuer `macro-worker-run`: every other service's validator refuses it (a
test runs the shared `decode_jwt` handler against one). The bootstrap gives
`main` a `worker` client (`worker.rows.read|add|update`) in place of the
SDK. Each call (`worker_run_calls_router`) re-checks the token against the
stored run (running, same run, worker, version, team and person), the
team switch (a paused team also cancels the run on this host), the
profile's call limit (200 or 2,000) and the manifest, then reads or writes
through `AppData` as that person. A run a program asked for carries it
(`RunProgram`, in `StartRun` and the run token): a routine's run
(`RunAs::RoutineOwner`, or a routine code step's token on the run route)
writes rows under its routine's id (`as_routine`, the `agent_correlation`
routine claim), and an agent's (the RunWorker tool, as its context's
`actor`, or an agent's SDK token on the run route) writes them as that
agent acting for the person (`AppData::write_row`'s `acting_bot`). Either
way the databases events those writes publish never start a routine.
Runs a person, the inbound webhook or an API key started carry neither,
and may start the `database.row_added` / `database.row_changed` routines
watching the table.
At most `MAX_CALLS_IN_FLIGHT` (4) calls of
one run proceed at once on a host; the rest wait their turn after the token
check and before any database work.

`worker.rows.upsert` finds the row whose key column (text or number) holds
the key cell's value through `AppData::rows_with_key` and changes it, or
adds one, while holding `WorkerRunRepo::lock_key` (a transaction advisory
lock named `row-upsert:<table>:<key>`, the same name a keyed database
webhook delivery takes), so two upserts of one key never both add. One
call.

`worker.fetch` calls an outside API through a custom connection the
manifest's `customConnections` names (checked on save to be the team's, through
`ConnectionTeams`; a consent covers them like any right). The run service
asks `ConnectionFetch::prepare` (no network), then the outside-action meter
(`WorkerOutsideMeter`, the platform's in the harness; `RefuseOutsideCalls`
otherwise), then `send`. The sandbox's network does not change: the harness
makes the call and adds the login (`crates/custom_connections`).
`prepare` refuses anything the connection does not declare (a GET/HEAD to
one of its confirmed read paths, or one of its confirmed operations; see
`crates/custom_connections`). A change must also be in the manifest's
`customOperations` ({connection, method, path}; on save each must be one of
the connection's confirmed operations, never one that reaches people, and
gets the connection's description, which the consent covers through
`rights()`), and at call time match the connection's operation exactly
(`WorkerManifest::makes_operation`), so a reworded or changed operation
needs a new save and allow. It then passes `check_fetch_write` before the
meter: only the team's owners and admins (`may_write_through`, the run's
RunAs person); no `HELD_WORKER_ACTION_WORDS` in `METHOD path` or any body
key; do-not-contact on the query and body fields
(`WorkerConnections::check_fetch_send`; the harness refuses it when no gate
is installed); and every email address or phone number in its query, body
or path placeholders (`reachable_values`, as `custom_connection:SEND_EMAIL` /
`SEND_SMS`). A value is a phone when it is written like one (after a
`tel:`, `sms:` or `smsto:` scheme is taken off) and `normalize_phone` reads
it, under any key: no key name exempts it. The
gate's refusal for a worker gives a count, never who. A refusal sends and
meters nothing. A change whose body names a person
(`PreparedFetch::names_people`) then waits for that person's approval of
the exact call (`PersonWriteHolds`, `person_write`: host, method, path,
placeholders, fields and who it reaches); the harness holds it in
`held_approvals` with an inbox note, and the identical call after approval
goes out once. Without holds wired (`NoPersonWriteHolds`) it is not sent.
A webhook call's token is looked up before its body is read
(`workers.webhook_token_lookup`, never at error level for an unknown token). A queued call
whose sealed body does not open (the key service failed) is requeued with
the usual backoff, never dropped; a requeue only acts while the host's lease
holds.
`worker.verifySignature` checks a delivery's signature against a declared
`signing_secret` connection in the host (one call, never metered); the
secret never reaches the program.

Connected apps (Workers phase 2): the manifest's `connections` lists apps
(lower-case slug) and the exact provider actions (upper-case tool slugs) a
worker may run; consent and approval compare it through `rights()`, so a
version that adds an app or action needs a new allow and a new approval.
`worker.connections.call(app, action, args)` posts to
`/workers/runs/{run_id}/connections/call`, which passes the same token
check, call gate and call count as the row calls, then, in order: the
manifest; owner only (the run must act for the worker's owner, so a
teammate's run never reaches anyone's account and a connection shared with
someone is never used); actions in `HELD_WORKER_ACTION_WORDS` (texting,
calling, campaign, workflow and sequence enrollment) are refused on save
and on every call; the do-not-contact check (`check_send`, the host's
reaching check, so any call naming a recipient is checked; refused before
any slot is taken); a slot from `PgRunRepo::take_connection_call`
(the run's connected-app calls, 20 or 200, and the worker's per UTC day,
1,000 calls, sends (`crm::domain::dnd::outside::looks_like_send`) up to
the worker's `daily_send_limit` (100 until its owner sets 1 to 500 through
`PUT /workers/{id}/send-limit`, their own session only), and 100 other
calls to actions not known to be read-only, all checked and taken under
the run's row lock and an upsert that refuses past the limit, with a
pending `worker_connection_calls` row); the outside-action meter; for an
email (`run/unsubscribe.rs` `classify`, before any slot: Gmail and Outlook
only), exactly one person or nothing: `GMAIL_SEND_EMAIL`,
`GMAIL_REPLY_TO_THREAD` and `OUTLOOK_SEND_EMAIL` naming one recipient, or
`OUTLOOK_REPLY_EMAIL` without copies, whose person the host reads from the
original (`OUTLOOK_GET_MESSAGE`: its `replyTo`, else its sender) and checks
for do-not-contact like a named recipient; any other send-like email action,
several people, or an unreadable original is refused. Each gets an
unsubscribe link from the host (`WorkerConnections::unsubscribe_link`)
added to the body as a footer, and nothing is sent when the host makes no
link (the provider's actions take no headers, so these sends carry no
`List-Unsubscribe`); the provider call
on the person's own live connection; then the meter's settlement and the
row's outcome. Everything outside this crate is the
host's object-safe `WorkerConnections` port (`NoConnections` until a host
wires its own, which refuses every call). Call rows hold no arguments or
answers and go after `RETENTION`.

The CRM (`src/domain/run/service/crm.rs`): the manifest's `crmContacts`
(true) lets `worker.crm.upsertContact` find or add the team's contacts, and
`pipelines` ([{pipelineId, fields, create}]) names each CRM pipeline
`worker.pipeline.upsertEntry` changes, the only fields it may set there
(the key field too) and whether it may add entries. On save each pipeline
must be one the saver may edit on the worker's team and each field one of
its settable fields (`WorkerCrm::pipeline_facts`); the pipeline's name and
the fields' own spelling are stored, and `rights()` covers contacts, each
pipeline, its fields and `create`, so any change needs a new allow and
approval. The columns those fields are (`fieldIds`) are stored on save and
sent with each call, so the CRM refuses a different column given an
approved name. Each call passes the token check, call gate and call count,
then the manifest (an undeclared pipeline, field, key field or add is
`undeclared`, whether or not the value would be written; names compare
trimmed and lowercased, in `sets()` and `rights()` alike), then, for a
contact call that carries do-not-contact, `WorkerCrm::hold_contact`, so an
opt-out is stored even when the limits below are used up, then
`PgRunRepo::take_crm_write` (the run's CRM writes, 50 or 500, and the
worker's 2,000 per UTC day in `worker_crm_days`, both under the run's row
lock; every admitted call counts, whatever it decides), then the host's
`WorkerCrm` as the run's person on the worker's team, which is
`crm`'s `CrmFeedService` (matching, review items, do-not-contact, stage
rules: see `crates/crm`). A call whose `fields` names one field in two
spellings is refused before the lock, so the lock and the CRM always mean
the same key. A limit refusal after a stored opt-out says the opt-out was
stored. An entry upsert holds `lock_key(pipeline, key)`,
the key in one spelling when it is a number (`key_text`). The tools'
descriptions carry one line about these calls; the detail is the system
skill `crm_data_feeds` (`crates/system_skills`), read on demand.
Nothing here sends anything. `NoCrm` (until a host wires its own) refuses
every call and every manifest naming a pipeline. A backlog of a few hundred
records fits one scheduled or webhook run (two writes a record), or several
manual ones.

Workers built from code projects (`src/domain/project.rs`,
`ProjectWorkerService`): a code project of kind `worker` is one worker
(`worker_entities.project_id`, unique). The host calls `materialize` with
each built main version of the project; it becomes the next
`worker_versions` row with `commit_sha` and `bundle_sha256`, saved as the
person who landed the change, after the same manifest check as an edit (and
unknown manifest fields refused). The project's creator's first save creates
the worker; after that only someone who may edit the worker adds versions.
The same code and rights add no version, so a change to a file the app does
not import leaves an approval standing. A version that came from a used
draft and changes the manifest's rights is saved with no saver
(`created_by` empty), since others may have written the draft: the owner
and the person who used it both allow it on the card before it runs as
them. While the project is deleted, the worker starts no new run
(`WorkerRepo::project_deleted`, a read of `code_projects.deleted_at`). Consent and approval are unchanged:
a new version needs a new approval before it runs unattended, and the
approved row now names the commit it was built from. Such a worker's code
changes only through its project: `update` with a source or manifest, and
`restore`, are refused, and `EditWorker` saves the project's files through
the host's `WorkerProjects` port (`NoWorkerProjects` until wired).

## Start here

- `src/domain/service.rs`: the item: create, edit, versions, consent,
  team switch.
- `src/domain/run/service.rs`: the run path and the worker-run calls.
- `src/domain/run/models.rs`: run, profile, trigger, limits.
- `src/outbound/pg_run_repo.rs`: limits under the team lock, settlement,
  retention. Its tests run the whole path on a migrated database.
- `src/inbound/toolset.rs` (feature `ai_tools`): `CreateWorker`,
  `ReadWorker`, `EditWorker`, `RunWorker`, `ListWorkerRuns` and the code
  contract every writing tool's description carries. No tool allows or
  approves a version. Runs go through the object-safe `WorkerRuns` port; a
  host hands over its run service with `WorkersToolContext::with_runs`, and
  until it does, `NoWorkerRuns` answers that running is not available. The
  run's trigger comes from the context's origin: `AgentRuns` (manual) or
  `McpRuns` (mcp).
- `src/inbound/axum_router.rs` (`/workers`), `src/inbound/run_router.rs`
  (`/workers/{id}/runs`, `/workers/runs/{run_id}`, and the private
  run-call routes), `src/inbound/webhook_router.rs` (webhook management
  and the public `/workers/hooks/{token}`).
- `src/domain/webhook/service.rs`, `src/outbound/pg_webhook_repo.rs`: the
  webhook; its tests call it over HTTP on a migrated database.

## Scope

- Owns: `worker_entities`, `worker_versions`, `worker_consents`,
  `worker_runs`, `worker_team_controls`, `worker_webhooks`, `worker_connection_calls`,
  `worker_connection_days`, `worker_crm_days`, worker grants (owner, team view).
- Not here: the sandbox process → `crates/code_execution`; row reads and
  writes → `workspace_apps`' `AppData` (`DatabasesAppData`); access rules →
  `crates/entity_access`; credits → the host's `WorkerRunMeter`; connected
  apps, do-not-contact and the outside-action meter → the host's
  `WorkerConnections`; custom connections and the outside call →
  `crates/custom_connections`; CRM contacts and pipeline entries → `crates/crm`
  (`domain/feed`) through the host's `WorkerCrm`.

## Boundaries

- Depends on: `entity_access` (`AccessibleWorkers`,
  `WorkerAccessLevelExtractor`), `entity_access_db_utils` (grants),
  `workspace_apps` (manifest and row types, `AppData`), `code_execution`
  (feature `sandbox`), `custom_connections` (domain ports and types), `crm`
  (do-not-contact and the feed's ports and types).
- Used by: `services/agent_harness_service` (routes, sandbox, meter, and
  routine runs through `scheduled_action`'s `RoutineWorkers`), only when
  `WORKERS_ENABLED` is on; `crates/ai_tools` (tools in every host but
  subagents; feature `ai_tools`).

## Checks

- `cargo test -p workspace_workers --all-features` (needs `DATABASE_URL` to
  a local Postgres; `sqlx::test` migrates a fresh database per test over
  `fixtures/teams.sql`).

## Gotchas

- `worker.rows.add/update/upsert` send the program's `cells` as written; the
  run routes read an object keyed by column id (what the reference shows)
  or a list (`workspace_apps`' row types).
- Serve `worker_run_calls_router` only on the private address passed to
  `WorkerSandbox`; mounting it publicly gives nothing (tokens never leave
  the host) but is not where it belongs.
- A run token only verifies on the process that minted it, which is the
  process whose sandbox runs the program.
- A custom connection's GET or HEAD whose path names a send (older rows)
  passes the same manager and do-not-contact checks as a write. The DND tool label is fixed;
  never put its raw URL path into a refusal or run output.
- Not a Soup kind, not channel-shareable, not favoritable; `GET /workers`
  is the catalog.

## Related

- Design: `docs/amalgament-built-things.md` · Sibling: `crates/workspace_apps`

Webhook call bodies and headers are stored only sealed
(`worker_webhook_deliveries.sealed_payload`, through `custom_connections`'
`SecretSealer`, bound to team and webhook, KMS purpose
`worker-webhook-delivery`), sealed once in `PgWebhookRepo::claim` and opened
only in `lease`, where the run reads them; a payload that does not open
starts no run (`not_started`). A host without the key takes no calls
(`WebhookRefusal::Unavailable`, 503): nothing is stored or claimed.
