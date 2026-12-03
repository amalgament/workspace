# agent_egress

## What it is

Part of agent sessions: the security boundary for sandboxed coding agents.
A sandbox running model-authored code holds only a short-lived session
token; this crate resolves that token to the right upstream credential (an
MCP app, a custom server, or a GitHub installation token) on each request.

## Start here

- `src/lib.rs` doc comment: the full request flow (session token → grant →
  credential port → forward).
- `src/domain/service/actor.rs`: per-call requester/owner selection and cross-account approval policy.
- `src/outbound/actor_mcp.rs`: independent authenticated MCP sessions for tool listing/calls; credentials never share upstream session state.
- `src/domain/service.rs`: `EgressServiceImpl` — steps 2 and 3 (token → grant,
  grant → credential).
- `src/domain/ports.rs`: `SessionAuthority`, `McpCredentials`, `GithubTokens`,
  `Forwarder`.
- `src/outbound/mcp_credentials.rs` / `macro_mcp.rs` / `custom_mcp.rs` /
  `github_tokens.rs`: the credential resolvers.
- `src/inbound/axum_router.rs`: the HTTP entry point the sandbox calls.
- `POST /model/v1/messages` (`EgressService::proxy_model`, port
  `MeteredModels`): a sandboxed coding agent's Anthropic Messages calls.
  Off (404) unless the service was built `with_metered_models(Some(..))`.
  The session token comes as a bearer or `x-api-key`; the payer is
  `ModelPayer` built from the grant (session owner), never from the request;
  a non-billable session (`SessionGrant.billing`) is a 403 before anything
  is read, reserved or sent; a model `MeteredModels::offers` refuses is a 400 before anything is sent;
  only the body reaches the port, so no caller header can go upstream.
  Every failure on this route is Anthropic's error envelope
  (`domain/model_error.rs`, `model_handler`): a plain message and a stable
  `error.code` (`out_of_credit`, `rate_limited`, `timed_out`, `too_long`,
  `provider_down`, `model_refused`, `not_offered`, `not_billable`), with the
  status the client acts on (402, 429, 504, 413, 503, 400, 403); a token
  problem stays the plain 401. `model_error::from_upstream` rewrites a
  provider's error body the same way, so it never passes through. The web
  app maps the codes and words in `turn-failed-label.ts`.
  `ModelPayer::turn` is the grant's running turn (`TurnPrompter::action_id`),
  which the harness stamps on the usage as `agent_turn_id` (attribution
  only; each request stays its own funded run).
- `src/domain/sandbox_tools.rs`: a managed sandbox (`SessionOrigin::ManagedSandbox`)
  works on direct tools (owner decision, 2026-11-27): it is listed
  `MacroCatalog::ManagedSandbox`, `direct_tools::DIRECT_STARTER_TOOLS` plus
  `MANAGED_SANDBOX_MACRO_TOOLS` (lookups, skills, team memory, apps and the
  code-project tools) of Macro's server, then the meta-tools, which the
  egress answers as for a direct runner (no header needed: the origin comes
  from the verified token), when the service was built
  `with_compact_sandbox_catalog(true)` (the harness: when a Deno runtime is
  configured). The full catalog (about 770 KB of schemas) outgrew the
  coder's 200k-token prompt. It has no code mode: the harness's internal
  server neither lists nor runs it for a managed-sandbox token. Only a full listing is cut (`MacroCatalog::cut`): one
  that is already the code-mode surface (`ExecuteCode` listed), or that the
  cut would leave empty, passes through. Only `tools/list` is cut, in `exchange_result`: every
  `tools/call` keeps its actor, approval, metering and send checks, and every
  other token, connected app and custom server keeps the full listing.
  A request to Macro's server carrying `x-amalgament-catalog: runner`
  (`COMPACT_CATALOG_HEADER`, sent by an opencode chat runner's config) is
  listed `MacroCatalog::Runner`: the managed-sandbox core plus
  `RUNNER_MACRO_TOOLS` (apps and dashboards). The header only narrows a
  listing; calls are checked as before. With `x-amalgament-catalog: direct`
  (every opencode chat runner) it is listed `MacroCatalog::Direct`:
  `direct_tools::DIRECT_STARTER_TOOLS` plus the meta-tools `SearchTools`,
  `DescribeTool` and `CallTool` (`src/domain/direct_tools.rs`,
  `src/domain/service/direct.rs`). Search and describe read the public
  listing as the owner; a `CallTool` is rewritten into a `tools/call` of the
  named tool (missing `acting_as` defaults to `requester`) before the actor,
  approval and turn checks run, and runs only a tool of that same catalog
  (`direct_call_refusal`). Called by name, a direct caller's tool must be
  one its listing keeps (`MacroCatalog::lists`: the starter set, and for a
  managed sandbox its core); any other is refused unsent and reached only
  through `CallTool`. A direct caller sends Macro's server one JSON-RPC
  request with an id at a time, or a lifecycle notification
  (`notifications/initialized`, `notifications/cancelled`):
  `direct::allowed_direct_request` refuses a batch, any other
  notification, a response and a body it cannot read before anything is
  sent, and forwards the request as it read it; without the actor
  transport such a caller is refused outright. Known follow-up (after
  5.2.9 launch): a chat runner is a direct caller only because its config
  sends `x-amalgament-catalog: direct`, so a runner request without the
  header gets the full catalog, code mode included. That is not an
  escalation (the token is the session owner's, who has the full catalog
  over MCP, and approvals, deletes and metering still apply), but mint
  chat-runner tokens with a runner origin, as the coder's carry
  `ManagedSandbox`, so direct mode comes from the token, not a header. No direct caller has code mode (Security review,
  2026-11-27): `ExecuteCode`, `DescribeCodeTools` and `ReadCodeDocs`
  (`direct_tools::CODE_MODE_TOOLS`, any case) are cut from every direct
  listing even when the server answers with only them, left out of search
  and describe, and refused through `CallTool` or by name before anything
  is sent, whatever the public server's own gates would allow. The
  harness pins both listings' sizes
  (`public_mcp/tool_service/test/managed_sandbox.rs`, `direct_catalog.rs`).
- `SessionMcpExchange` (`src/domain/service/actor.rs`): in-process
  `tools/list`/`tools/call` on a connected app or custom server for a caller
  that authorized against the session itself (code executions'
  `macro.connectedApps`). It reads the grant by session id
  (`SessionAuthority::authorize_session`), never reaches Macro's own server or
  previews, and shares the actor path's credential resolution and
  not-connected answers. A call as the owner in a turn someone else prompted
  is held per call through `OwnerApprovals::hold_in_process`, the same
  approval record as the native tool gate. A code execution's call comes
  through `exchange_within` and never waits for a person inside its program
  (`approval/program.rs`, `OwnerApprovals::ask_for_program`): it opens a card
  keyed by the exact call (`program_call_key`: turn, app, tool, canonical
  arguments, stored as the row's `request_id`) and returns at once with
  `waiting_for_approval`. The card stays open after the program ends and is
  cancelled at turn end. A rerun of the identical call in the same turn uses
  an approval given within `APPROVAL_REUSE_WINDOW` once
  (`ToolApprovalStore::claim_approved`, `consumed_at`), or waits on the open
  card until shortly before its own deadline (`InProcessCall.wait`) and leaves
  it open. Different arguments, a used approval or a refusal ask again. Once
  the owner approves a call on an app in a turn, later calls on that app in
  that turn that only read skip the card (`AppTurnApprovals`, in memory per
  replica): `reads_only` trusts the tool's own MCP annotations
  (`destructiveHint`, `readOnlyHint`, read from the app's tools/list) and
  falls back to its name, failing closed. Writes always ask, a refusal is not
  remembered, and system turns still ask first.

- `SessionGrant::unattended` (`AgentSession::is_unattended`: a routine's
  run, a routine draft): nobody would answer a card, so every hold of such
  a session (the forward path's streamed hold, `actor_exchange`'s Macro
  delete and outward holds, `hold_owner_call`) goes through
  `held_answer`: it asks as a program does (`ask_for_program`, keyed by the
  exact call in the turn), answers at once with
  `waiting_for_approval_unattended`, and forwards an identical call once
  its card was approved. It never waits out `HOLD_LIMIT`. The card lapses
  with the turn, so the text says it will not run later and the routine
  must run again after approval (a persistent held runner for egress calls
  is a follow-up).

- `src/domain/approval/deletes.rs`: deletes always ask (owner decision,
  2026-11-19). A Macro tool named `Delete*`/`Remove*`, `MoveToTrash`,
  `DropDraft`, `DisconnectConnection`, or a `QueryDatabase` whose SQL says
  DELETE/DROP/TRUNCATE as its own words (`database_sql::statement_deletes`;
  quoted text and quoted names never count) waits for the owner's card in every turn, the owner's
  own included (`SessionGrant::approval_prompter`, the in-app
  `OwnerApprovalGate`, and a requester's own call in `actor_exchange`). No
  standing approval covers one, and "Approve and remember" on a delete
  approves it once. A code execution's program asks through
  `SessionMcpExchange::ask_program_delete` (`DeleteFromProgram`, keyed by the
  exact request, card then rerun as in `approval/program.rs`).

- `src/domain/approval/outward.rs`: anything that leaves the workspace asks
  (owner decision, 2026-11-25). `sends_outward` names it: on Macro's server
  `MACRO_OUTWARD_TOOLS` (confirmed sends and creates, calendar updates,
  workspace invitations, `CallConnection`, `PublishApp`) plus
  `CreateCalendarEvent` with guests, `ChangeBooking` but attendance,
  `UpdateSharing` to a public link and `SetFormAccess` to a public audience;
  on a connected app every tool `reads_only` (by name, never the app's own
  hints) does not call a read; on a custom MCP server (`custom_server`, own
  or team-shared) every tool, and a custom server's read hints never spare a
  card in `hold_owner_call`. Such a call waits for a card in every turn, the owner's own
  included, whatever Ask first says (`SessionGrant::approval_prompter`, the
  in-app `OwnerApprovalGate`, `actor_exchange` and `hold_owner_call` for a
  requester's own account, whose card is the requester's), is refused before
  any turn, and is never covered by a standing approval (`never_standing`;
  "Approve and remember" approves it once). Inside a program each one asks by
  its exact call (`program_call_key`), whatever approved the program; a
  program's confirmed send asks through
  `SessionMcpExchange::ask_program_outward`. Internal work is not decided
  here. Known gaps: a channel message to a channel with outside guests, a
  program's direct Macro SDK calls that reach people (guest invitations,
  calendar updates), and `WebFetch` to a URL that carries data.

- `src/domain/approval/ask_first.rs`: Ask first (owner decision,
  2026-11-20). Each person's choice (`agent_session::domain::ask_first`, off
  for anyone who never chose (off for launch, 2026-11-21), `GET/PUT /agent-ask-first`, which a program
  may not turn off) is read through the `OwnerAskFirst` port only for a call
  `changes_things` in the owner's own turn (`SessionGrant::ask_first_applies`),
  and then passed into `approval_prompter`; the in-app `OwnerApprovalGate`
  applies it the same way. `changes_things` fails closed: a Macro tool is a
  read only if `MACRO_READS` lists it (`QueryDatabase` only for read-only
  SQL) or its name says it reads; `ExecuteCode` is not itself a change. A
  choice that cannot be read asks. Unwired (`with_ask_first` unset) asks
  nobody beyond deletes and confirmed writes. A code execution's program
  asks through `SessionMcpExchange::ask_program_change` (`ChangeFromProgram`):
  one card for the whole program (its source and first change, keyed as
  `approval/program.rs` keys a call), only in the owner's own turn with Ask
  first on; somebody else's turn already held `ExecuteCode` itself.

- `src/domain/approval/deletes.rs` `always_asks`: a delete, or a Macro tool
  that adds an outside system (`ADDING_OUTSIDE_SYSTEM`: `ConnectMcpServer`),
  waits for the owner's card in every turn and is never remembered. Over
  public MCP there is no card: the server is added turned off and the
  person turns it on on the page the tool links to.
- `src/domain/service/custom_methods.rs`: a custom server (`McpDestination::Custom`)
  is sent only `initialize`, `notifications/initialized`, `ping`,
  `tools/list`, `tools/call` and `notifications/cancelled`, one JSON-RPC
  message at a time; every other method, notification, response and batch is
  refused before it is sent, since only `tools/call` passes a gate (Codex
  review, 2026-11-25). A custom or shared server's own word never lowers
  authorization: its `readOnlyHint` and its tool names never spare an
  approval card (`AppTurnApprovals` applies to connected apps only), and
  under Ask first every call to one is a change (`changes_things` on a
  `custom-`/`shared-` slug). A shared server's call for the session owner
  goes through the same `approval_prompter` hold as their own server's.

## Scope

- Owns: resolving a session token to a scoped upstream credential and
  deciding whether a request is allowed; never names a destination itself.
- Not here: byte-shovelling the forwarded request — `src/outbound/forwarder.rs`
  is a thin port deliberately kept separate so the decision logic is testable
  without a socket.

## Boundaries

- Depends on: `agent_session` (session/owner lookup), `agent_runtime_protocol`.
- Used by: `agent_harness_service`, `preview_gateway`.

## Recipes

- Add a new upstream credential type: `src/domain/ports.rs` (new port) →
  `src/outbound/` (adapter) → `src/domain/service.rs` (dispatch) →
  `src/domain/approval.rs` if it needs owner approval.

Require `acting_as: requester | owner` on account-using session MCP calls;
resolve it before credentials, strip it before upstream dispatch, and ask for
approval only when the selected account differs from the verified requester.
Check turn authority through `TurnPrompter::acting_user()`: System turns never
inherit requester access, including malformed records retaining a user ID.
Keep discovery on the session owner's configured catalog. Requester-only
integrations are not advertised by this version. A missing selected connection
returns an actionable tool error; never fall back to another account.
Actor selection covers executable tool calls; initialization and other non-tool
MCP methods retain their existing owner proxy behavior. Git and preview egress
retain their existing session/repository identities.

Git spends the owner's GitHub installation, so it follows the owner-access rule
(`src/domain/service/git_access.rs`, checked before any token is minted): in
the owner's own turn it runs; in a turn anyone else prompted it is held through
`OwnerApprovals::hold_in_process` as `github_git` / `git_fetch` or `git_push`
(standing approvals apply) and refused with `GitNotApproved` (403) unless
approved. "Anyone else" includes nobody: a system turn (a notification or
automation waking the session) and a bot's turn on nobody's behalf are held
too, even in the owner's own session, and the card says why (owner decision,
2026-11-18: such a turn can carry other people's content). One
card covers one operation (fetch or push) for the rest of its turn
(`GitTurnApprovals`, in memory per replica, keyed by session, turn action id
and operation); a refusal is not remembered, and the push card says it covers
every branch and tag, force pushes and deletions included; before the first turn only a fetch from the sandboxed coder's own
session (its readiness clone) passes, never a push and never an external
runtime. "Its own session" is the token's origin, not the bot id:
`SessionOrigin::ManagedSandbox` is minted into the token (`msbx.` prefix, not
base64url) only where the harness opens a sandboxed coder session and spawns
its sandbox (`AgentKind::egress_token_origin`); an external bind or an
in-process agent mints `Other`, and a grant read by session id is `Other`.

The approval rule is on for every provider, with every sandbox switch off
(owner decision, 2026-11-18). It is the one intended behaviour
change with the switches off: git in a turn someone other than the owner
prompted now waits for the owner's approval on Daytona and local sessions
too. The owner's own turn is unchanged
(`git_in_the_owners_turn_is_unchanged_for_daytona_and_local_sessions`).

A session can work on a code project instead of a GitHub repository: its
row's `repo_url` is `code-project:<uuid>` (`agent_session::domain::
code_project_source`, the one parser), read into `SessionGrant.code_project`
and never as a GitHub URL. Its git goes through the `CodeProjectGit` port
(`with_code_project_git`; unset refuses with `CodeProjectUnavailable`): a push
(`info/refs?service=git-receive-pack` or `git-receive-pack`) is refused with
`CodeProjectPush` before anyone is asked or anything is minted, because a code
project takes changes only through its tools (secret scan, size cap, author
record). A fetch follows the git approval rule above, then the adapter checks
the project is in the owner's team and mints a two-minute, read-only
Artifacts token for that one repository. The GitHub installation is never a
fallback. The approval card names the project.
A custom server a teammate shared is `McpDestination::Shared`, on
`/mcp-shared/{key}`. Nothing there is forwarded as bytes:
`domain/service/shared.rs` answers the handshake itself, lists and calls
through the actor transport, and sends a call only after the share gate
(`mcp_client`'s `authorize_server_use`, behind the `SharedServers` port and
`outbound/shared_mcp.rs`) allowed and recorded it. A share is used only by
the person who prompted the turn, in a session whose record says a person is
behind it; a routine or any other turn is refused. Other methods, batches
and non-POST requests are refused. See `crates/mcp_client/SECURITY.md`.

## Checks

- `cargo test -p agent_egress` (`SQLX_OFFLINE` unset).

Session-egress Macro API tokens (`MacroApiTokens::mint`) carry the session's
bound agent (`agent_session.bot_id`, read off the row as `SessionGrant.agent`) as
their signed `agent_id` claim and retain `agent_session_id` provenance, so
code mode can mint a fresh invocation correlation. Cache credentials by owner,
agent, and session. The bot
never comes from the request. `MacroApiTokenSigner::mint_for_agent` callers
(code mode) choose the claim themselves, plus an optional signed `agent_via`
client label (public MCP code mode signs the MCP client's name) and a
`SignedCorrelation`: the code-mode correlation and its session's scope, signed
as `agent_scope` so services with no database enforce it too; `mint_for`
signs none of these claims. `mint_for_routine` signs the routine whose run the
token acts for (and optionally an agent; `None` writes as the owner, and a
scope, `dry_run` for a routine's dry run).

## Gotchas

- `with_send_check` checks every connected-app and custom-server
  `tools/call` for do-not-contact before metering or forwarding, whether or
  not outside actions are metered (custom servers are never metered, and
  their other requests pass unchanged); a refusal is answered to the agent
  as a tool error.


- Never let the sandbox see an upstream credential directly; every egress
  path must go through a port here, not a bypass in the harness.
- `ReqwestForwarder` and `HttpActorMcpTransport` build their clients from
  `mcp_client::outbound::guarded_http::client_builder` and check IP-literal
  URLs before sending: a custom server's URL is whatever its owner typed.
  Their `AddressPolicy` comes from the environment, so only a local stack
  reaches private addresses.
- `with_deployment_upstreams` is the one exception: a second forwarder and
  actor transport, built with `AddressPolicy::AnyAddress`, used only for
  `McpDestination::Macro` and `McpDestination::Preview` and only when the
  resolved URL equals the one configuration gave (`deployment_upstream` in
  `src/domain/service.rs`). Connected apps, custom servers and git never use
  them. Never pass it a URL that a request or a stored row can influence.
- `sanitize_request_headers` also drops the headers that name an identity or
  a key to our own services (`x-macro-user-api-key`, `x-internal-*`,
  `x-document-storage-service-*`). The internal ones mirror the edge's strip
  list in `infra/amalgament/Caddyfile`; keep the two in step.

## Related

- Rules: `.agents/rules/rust/security.md`, `.agents/rules/rust/architecture.md`
