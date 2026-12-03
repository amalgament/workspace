# JavaScript execution

## Scope

Runs a bounded JavaScript program in a fresh Deno process inside the calling
service. Session authentication, token issuance and execution storage belong to
`crates/agent_code_mode` and its composition root.

## Start here

- `README.md`: permissions, limits and the program contract.
- `src/domain/service.rs`: admission and cancellation.
- `src/outbound/deno.rs`: process lifecycle, restricted permissions and the
  import map (`NODE_ALLOWED`, `NODE_BUILTINS`; blocked built-ins resolve to
  `deno/unavailable.mjs`).
- `src/outbound/deno/bootstrap.mjs`: program loading, unattended dry runs,
  removing every way to the network but `fetch`, and final JSON protocol.
- `src/outbound/deno/check.rs`: type-checking TypeScript against the SDK.
- `src/domain/operations.rs`: the generated operation catalog (labels, routes,
  read or write) and the SDK fingerprint.

## Gotchas

The bundled public SDK makes ordinary HTTP requests. There is no tool-name
proxy or host-call bridge. Cancellation stops the process; it does not roll back
completed API writes. SDK and Handlebars bundles, the operation catalog and
the SDK's type declarations come from `crates/code_mode_assets`, generated from
the public SDK at build time by `packages/code-mode-sdk`. A POST that only reads
must be listed in the generator's `postReads`, or dry runs skip it.
The SDK adds `x-macro-sdk-verb` to each generated call from the hand-assigned
registry; the header is attached to that call's options before request dispatch.

Every request to an SDK origin carries `x-macro-code-execution: 1`, whatever
credential it carries. A program can drop it with a raw `fetch`, so a refusal
that must hold reads the credential's signed claims too: every code-mode
credential, public MCP's included, signs an agent or a routine
(`macro_authorization::is_program_run`). APIs that ask a program to
confirm what a person picks by opening something read it; the calendar
mutation routes demand the copy's `inbox` from such requests, the calendar
create route refuses them, and the email send and schedule routes refuse
them unless the schedule quotes the user's approval
(`macro_authorization::is_agent_run`). The email sign-in and the MCP OAuth
broker take no credential, so the header is what refuses a program there.

`RunEnvironment::endpoints` carries the SDK's hosts and the web app origin; the
host fills both from `macro_service_urls`. Leaving `webAppUrl` out of
`new Macro(...)` makes the SDK default to prod, so `webUrl()` links on dev and
local would point at macro.com.

The bootstrap bans timers before importing `main.mjs`, and the import map points
node timer modules (and, in attended runs, worker modules) at `timers.mjs`; every
other built-in outside `NODE_ALLOWED` goes to `unavailable.mjs`. Bumping
`DENO_VERSION` means running `every_node_builtin_but_the_allowed_ones_is_unavailable`
and adding any new built-in to `NODE_BUILTINS`. The bundled SDK's only timer is
the SSE reconnect delay, so a reconnecting event stream fails the same way.

A worker run (`RunEnvironment::worker` set, from `crates/workspace_workers`)
gets `main({input, worker, ...})` instead of the SDK: `worker.rows.*` and
`worker.connections.call` post to `{baseUrl}/workers/runs/{runId}/...`, and its `hosts` hold only that base
URL, so it is the run's one network destination. Unset `input` and `worker`
are left out of the context, so other programs see what they always did.

The bootstrap replaces a result's `data` larger than `Limits::max_result_bytes`
with an outline and preview, keeping `reviews`; the frame limit stays the backstop.
An unattended result is never summarized: later routine steps read it whole, so
one over the limit fails the run with a message saying so.

A session's program (session and execution ids set, not unattended, not a
worker) asks before it deletes. `src/domain/deletes.rs` says which SDK
operations may delete (`DELETE` routes but a short housekeeping list, trash
and pipeline-entry removal, `queryDatabases` whose SQL says DELETE, DROP or
TRUNCATE, `applyDatabaseOps` with a deleting change); the bootstrap gets them
as `deletes` and its `fetch` (raw fetches included) posts each matching
request to the harness's `code-executions/{id}/deletes` route before sending
it. Only `{"status":"approved"}` sends it; otherwise the program gets a 409
whose `message` says it waits for the owner's card or was declined.

The same programs ask before they change anything, for Ask first
(`src/domain/changes.rs`: every catalog write but code mode's own session
routes and `SAVES_NOTHING`; `queryDatabases` only for SQL that does not only
read). The bootstrap gets them as `changes` and posts the first one to the
same route, one ask at a time. `{"status":"programApproved"}` sends it and
every later change of that run without asking; a refusal or a wait is
repeated to the run's later changes without asking again. Deletes still ask
per call. Off for launch (`PROGRAMS_ASK_FIRST` in `outbound/deno.rs`, owner
decision 2026-11-21): `changes` is never sent, so a program's changes go
without asking and only its deletes ask. The ask fails in in-app sessions
(503, no card); fix and test that wiring before turning it back on.

## Checks

- `cargo test -p code_execution --lib -- --include-ignored` from the repository
  root with Deno available; real-process tests exercise permissions and cleanup.
