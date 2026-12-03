# scheduled_action

## What it is

Serves agent sessions' automations ("routines"): the reusable domain and adapters for
scheduled and event-triggered agent automations — cron-style schedules plus
Kafka/Jev-gated event triggers that run a target (agent, workflow) and track
each run.

## Start here

- `src/lib.rs`: module map — `domain`, `inbound`, `outbound`, `swagger`.
- `src/domain/service.rs` + `src/domain/ports.rs`: the orchestration service
  and the ports its adapters implement.
- `src/domain/event_trigger.rs` + `src/domain/target_runner.rs`: how an event
  (Kafka or polled) turns into a dispatched run.
- `src/domain/program_runner.rs`: runs a routine's steps (`crates/routine_program`)
  in order: code steps through the `RoutineCode` port (the harness's Deno
  executor, with the owner's access) and at most one agent ("Ask
  AI") step through `target_runner.rs`. An old single-agent task runs as one
  agent step. Event trigger conditions are answered before a run starts
  (`event_runs/condition.rs`), not by the runner.
  Each code step's credential says who it writes as (`CodeRun::acts_as`,
  from the task's `dangerously_operate_as_user`) and carries the routine id;
  the run records it as `run.code_acts_as`.
  `run_context` builds what code receives: the trigger's time (not the
  clock), the schedule's zone or else the owner's, and the previous run
  (`ScheduledActionRepo::run_history`, skipped runs excluded). Every tool and
  code step's output is recorded on its step and the run records its `run`
  info, for the run page.
- `src/domain/code_check.rs`: saving a routine gives its steps ids, type-checks
  all its code steps together and stamps the task's `sdk` (the version from
  `routine_program::code_version`); unchanged code already checked against the
  current version isn't checked again.
- `src/domain/catalog.rs`: `GET /scheduled-actions/catalog?timezone=` serves
  `routine_program`'s catalog to the new-routine flow: each trigger as an
  `ActionTrigger` with schedules in that zone, and code steps only where code
  can be saved.
- `src/domain/drafts.rs` + `src/inbound/draft_router.rs`: `POST
  /scheduled-actions/drafts`, AI drafting a routine, a step to add, or a
  change to a code step from the person's words (Draft it and the step
  boxes in the web editor). The draft runs in a hidden agent session
  (`RoutineSessions`) of the in-process Macro agent: the person's own
  (source `user`, origin `requested`) but hidden, a background session
  (`AgentSession::is_background`) that notifies nobody and
  only the scheduler may delete, never counted as a routine's run. It runs
  as the person, with direct tools and no code mode (the in-process
  engine's unseen turn: `agent_inmem` `outbound/rig_engine/unseen.rs`, which
  refuses sends, deletes, the web and saving or running the routine), on the
  model their Ask AI steps use
  (`DraftContext::agent_model`), and the session admits and bills its
  turns as agent session usage. In the harness the drafter first finds
  what the words name (`drafts/finding.rs`, `RoutineDrafts::with_finding`):
  a call on the fast model (`finding/find.md`, admitted and billed as the
  person's automation usage through `DraftModel`) names the items the words
  refer to and the SDK areas the routine needs (`RoutineCode::sdk_areas`),
  given up after `FIND_TIMEOUT`. The `NameLookups` port finds each name
  among the kinds it searches (`NameLookups::kinds`), and `settle` keeps
  it only when exactly one item of its likeliest kind has it; a name none
  or several have is left for the person to pick, never guessed. A name
  whose likeliest kind the port doesn't search is not asked; nor is it
  reported or left: the prompt lists it under "Not looked up" and the
  session looks it up with its own tools (`Lookup::unsearched`), so a kind
  the port learns is looked up first with no change here. So is a name a
  likelier kind the lookup couldn't read in full (`NameAnswers::unavailable`,
  or `NameAnswer::unavailable` for that name alone)
  might have (for a name of no likely kind, any kind it couldn't search,
  unless two items already have it), and every name when the lookup
  fails. Names the lookup would refuse (empty past a leading `#`/`@`, over
  200 characters) are never asked. A find that fails, times out or gives
  no answer to read still drafts: the prompt lists every item the request
  names as not looked up (`Lookup::unread`, `routine.draft.find_failed`),
  with the areas that find the commonest items (`LOOKUP_FALLBACK_AREAS`),
  as for a name of no known kind. A background draft cancelled while its
  items are found stops before its session starts
  (`RoutineDrafts::cancelled`). The session is then given instructions
  (`finding/instructions.md`, built by `FindingPrompts`): drafting's rules,
  how to use found and left items (`finding/items.md`: a trigger filter by
  id, a code step's text knob by exact name, Ask AI instructions or a
  condition by name and id; a new item the request asks for is created
  once and used by id), the code-step guide, Macro's catalog code
  routines as examples (in the scheduler's shape the hand-back takes), and
  the `ai` area's reference for code steps.
  They are the same for every draft on one model with the same mix of
  code and conditions, so the agent puts them in its cached prompt prefix
  (`PrepareRoutineSession::instructions`). A code step never messages or
  emails the routine's owner (Macro refuses a message to oneself): telling
  the owner something is an Ask AI step's job. The prompt carries only the
  request, the owner and time, the found and left items, and the reference
  of the areas named, or of the commonest ones when the SDK has none of
  them, then of up to three areas that find the names not looked up (a
  person in `users`, a database in `databases`: `kind_area`), each name's
  likeliest kind first, as the budget allows
  (`RoutineCode::area_reference`). A draft that may not write code
  (`code_available` is false: it needs the SDK, and `DraftContext::code` or
  a request changing a code step) is told to use an Ask AI step instead,
  and its prompt carries only the areas that find the names not looked up:
  it still looks them up.
  Progress reports the admission (`DraftMilestone::Admitted`, which answers
  a background start before anything is looked up) and what was found and
  left by name (`DraftMilestone::Found`). Without finding (tests), the
  prompt is the brief (`brief`): drafting's rules, the code-step guide and
  the examples. Either way the session hands the routine back with the
  harness's internal MCP tool `SubmitRoutineDraft`
  (`agent_harness_service` `internal_mcp/routine_drafts.rs`: `{name,
  trigger, steps}` in the scheduler's shape, and `created`), which calls
  `check_action` (saving's checks, nothing saved) with
  `CheckCaller::DraftSession`: the session the request's own credential
  authenticated, never one an argument names. It is listed only to a
  hidden background session given instructions, and a session that is not
  the caller's draft is refused (`NotDrafting`). It answers `ok`,
  `problems` and failing `steps`, the verdict `macro.routines.check` gives. The draft's
  `created` merges what its checks named with what its recorded activity
  shows (`SessionCreations`, read `ACTIVITY_SETTLE` after a turn that ended
  without a passing check, since activity is written asynchronously; a
  passing check already names it), each marked `used` when the routine
  references it, so the review can show items made for nothing or the
  routine's work done early. A check from a draft's session (its own, or
  a code-mode invocation's found through `RequestSessions`,
  `CheckCaller::Invocation`, which `POST /scheduled-actions/check` still
  takes) is kept on its
  `scheduled_action_draft` row (`DraftHandBacks`), so the session and the
  drafter may run on different replicas. The drafter reads the row every
  `POLL` and the session's turn every few polls (it reads the whole log);
  the first passing check ends the draft, else the turn ending does (all
  bounded by `DRAFT_TIMEOUT`). It turns the last passing check (else the
  last check) into the draft (a single agent task, which the SDK still
  accepts, becomes one agent step holding its prompt and user prompt, or
  fails the draft if it declares apps, which a draft can't hold, or that
  step breaks a program's rules), then stops and deletes the session and the
  row, also once it sees the request dropped mid-draft (the web composer,
  given no answer, sends the draft once more, `compose-routine.ts`);
  `RoutineDrafts::sweep` (every minute in the harness) cleans up drafts
  older than `STALE_DRAFT`, from the rows alone. Saving checks every id
  again. The `routine.draft` span records the drafter (`found` or
  `session`), names found, left and not looked up, the session id,
  checks, items created, the session's tool calls and turns, status
  reads, whether a single
  agent task became steps (`routine.draft.agent_task`) and outcome
  (`timeout` included), never the words or the names; `routine.draft.find` records
  the answer's size and `routine.draft.lookup` what it found;
  `routine.check` records whether a check passed and kept a draft's
  answer. `DraftContext` still accepts and ignores the `workspace` older
  web clients send. `bench/` is the drafting eval: 20 requests on a seeded
  workspace, drafted by Draft it and by a bare agent session on a local
  stack against the live model, timed phase by phase and checked three ways
  (the draft's shape, one run of the routine, a blind judge); `compare`
  says win, loss or noise against a baseline (see its README). Run it
  before and after a change to the instructions, the wait or anything else
  on the drafting path.
- `src/domain/drafts/jobs.rs` + `src/inbound/draft_job_router.rs`:
  background drafts, the same drafter without the waiting request. `POST
  /scheduled-actions/draft-jobs` validates the request and waits only for
  its usage to be admitted (the find call's admission, or a session's
  prompt; the blocking route's 400/402/503,
  plus 409 past `MAX_DRAFTING` drafting at once), then answers 202 with the
  job. The body carries a client-made `clientId`; a start sent again with
  it (the client resends when its connection drops) answers with the live
  job that start began and creates no session (`client_id` and a unique
  index per owner on the row). `DraftJobStore::begin_job` checks the
  repeat, counts and inserts in one transaction under a per-owner advisory
  lock, so starts sent together never pass the limit, and a repeat answers
  before the limit; it counts jobs drafting that started within
  `INTERRUPTED_AFTER`, through the owner's jobs index. `GET` lists
  drafting and unopened finished ones, `GET .../{id}` reads one (its
  `Draft` when ready), `DELETE .../{id}` cancels or discards one (404 when
  not the caller's). The job id is also its hidden session's, when it
  drafts in one. Its
  state, request (kind and words), progress, result, `finished_at` and the
  starting `traceparent` live on its `scheduled_action_draft` row
  (`DraftJobStore`, `state` NULL for a blocking draft, which keeps its old
  lifecycle). It runs on the receiving replica's `TaskTracker` under the
  shutdown token: shutdown fails it as interrupted. The start's own body,
  from the insert to admission, runs on the tracker too, so a dropped
  request can't leave a row without its drafter. The drafter is cut off at
  `JOB_LIMIT` (`DRAFT_TIMEOUT` + 60 s) and fails its job as timed out; its
  result write is tried three times. `INTERRUPTED_AFTER` is 60 s past
  `JOB_LIMIT`. A cancel from any replica marks the row `cancelled`; the
  drafter sees it on its next row read (`HandedBack::cancelled`) and
  deletes the session and the row, and its last update to the owner is
  `removed`, as is that of a job whose admission was refused. A
  finished job's session, or one cut off at `JOB_LIMIT`, is only stopped
  (deleted at once if it won't stop); it is deleted with its row, on
  discard or after `FINISHED_RETENTION` (7 days). `DraftJobs::sweep` fails
  rows still drafting past `INTERRUPTED_AFTER` (their drafter died) and
  deletes abandoned cancels and expired rows; `RoutineDrafts::sweep` skips
  job rows. The drafter reports milestones through `DraftProgress`
  (`drafts/progress.rs`; blocking drafts pass `Unreported`); a `watch`
  writer in the job's task writes each to the row and sends the owner a
  `routine_draft_update` message (`RoutineDraftUpdates`) without blocking
  the drafter, coalescing bursts. Progress carries counts, the trigger and
  step titles, and the names found (as stored) or left (as the person
  wrote them), never code or the request's text. Spans: `routine.draft.start`
  (`routine.draft.repeated` on a start sent again; the job's
  `routine.draft` span is its child), `routine.draft.cancel`,
  `routine.draft.jobs.sweep`, `routine.draft.interrupt`; no owner id
  (it holds an email). Replicas still on code without job rows sweep them
  as stale blocking drafts after `STALE_DRAFT`.
- `src/domain/suggestions.rs` + `src/inbound/suggestion_router.rs`: routine
  suggestions and the tools routines sessions write them with. The sessions
  themselves belong to generations (`crates/suggestion_generation`: an
  onboarding run once the inbox connects, then nightly, and on request), which brief each
  routines session through `RoutineSuggestionApi::brief` (`suggestions/prompt.rs`:
  the routines guide, the catalog for its surfaces, what was dismissed, and the
  newest 100 messages and connected apps inside `<untrusted>` tags, angle
  brackets in the data swapped so it can't close them; a nightly or manual
  brief adds review and retire, and only onboarding's asks for speed) and
  count what it suggested (`suggested`). A session hands back
  each suggestion through `macro.routines.suggest`
  (`POST /scheduled-actions/suggestions`), reads earlier ones through
  `macro.routines.review()` (`GET .../suggestions/review`) and retires open
  ones through `suggestion.retire(reason)` (`POST .../{id}/retire`); only the
  person's own open routines session in `suggestion_generation_session` may
  (the `GenerationSessions` port, found from the request's code-mode
  invocation like a draft's check; anything else is 403 `NotSuggesting`).
  Suggestions are never rewritten. Each has a stored `state` (`open`,
  `dismissed`, `retired`, `saved`), and only `RoutineSuggestionState::on`
  (`suggestions/state.rs`) moves it: retiring moves only an open one;
  dismissing an open or retired one is for good; saving wins from any state;
  nothing moves back to open. `pg_suggestion_repo::transition` applies it
  under the row's lock (`FOR UPDATE`, never the person's advisory lock), with
  its card's move (`proposed`, `dismissed`, `retired`, `done` with the saved
  routine as `produced`), in one transaction; `create_action` saves the
  owner's suggestion through `pg_suggestion_repo::save` (a template's id or
  someone else's changes nothing). A retired catalog pick may be suggested
  again; an open, dismissed or saved one never. Keeping takes the person's
  advisory lock (`suggestions_db_utils::lock_user`) and counts the session's
  kept suggestions and checks the catalog key under it (`Kept::SessionFull`,
  `Kept::Taken`); the partial unique index
  `routine_suggestion_open_catalog_key_idx` keeps one open pick per key
  against a writer without the lock. A drafted routine comes with its `card`
  (title, importance, categories) and is written with its `routine`
  suggestion in one transaction (`suggestions_db_utils`), refused when that
  would pass the suggestion limits. A catalog pick takes no `card`. Every
  kept and retired suggestion is logged in `suggestion_change`.
  `RoutineSuggestionApi::texts` words drafted routines for the suggestions
  feed (`suggestions/text.rs`): the first code step whose `sentence` reads
  with its knobs (`routine_program::sentence_runs`), else the description or
  name, and `ActionTrigger::describe` (`event_trigger/describe.rs`), the
  first trigger worded as the web app's routine editor words it, in English.
  `suggestions/decode.rs` is the trust boundary: a catalog key with knob values that fit their knob, or a drafted routine that
  passes saving's checks, kept switched off and never acting as the user; a
  one-line reason; no email address, phone number or street address in the
  reason or the drafted routine's words (`shown_text::personal_detail`, by
  shape); the session's surfaces. `GET /scheduled-actions/suggestions?surface=`
  never generates: per surface, drafted routines, then catalog picks (each
  best first, a second with the same catalog title or name left out), then
  catalog routines marked `suggest` as Macro's templates (stable ids,
  `template_id`) to `PER_SURFACE`, showing only open AI suggestions and
  skipping dismissed templates (permanent, `.../{id}/dismiss` for either
  kind) and templates saved from (`scheduled_action.suggestion_id`); its
  `status` is the person's latest
  generation's (`GenerationStatuses`). `onByDefault` marks at most two safe
  catalog picks AI rated likely kept, never one that affects others. Spans:
  `routine.suggestions.brief`, `.suggest`, `.review`, `.retire`, `.texts`; log events
  `routine_suggestions.generated` and `.surface` (from `record`, after a
  generation's routines sessions), `.suggested`, `.retired`, `.dismissed`,
  `.saved`.
- The `routine_suggestions.*` INFO logs (`suggestions.rs`, and `saved` in
  `service.rs`, which names the suggestion through the `SuggestionOrigins`
  port the harness sets with `with_suggestion_origins`) are the field
  contract of `infra/stacks/monitoring/monitors/routine-suggestions.ts`;
  renaming an event or field empties its dashboard or alert.
- `src/domain/service/sub_routines.rs` +
  `src/outbound/pg_scheduled_action_repo/sub_routines.rs` (the `SubRoutines`
  port): sub-routines. A routine created by a routine's run in progress is
  that routine's sub-routine (`ScheduledAction::sub_routine`: `parent_id`,
  `created_by_run_id`, `key`, `paused_by_parent`). The create's credential
  proves the run, never its body (`RunCaller`): a code step's token is signed
  for its routine (`agent_correlation::context::current_routine`), and an Ask
  AI step's code-mode invocation resolves to its session (`RequestSessions`),
  whose id is the run's id. A run's id is its claim's token
  (`ExecutionHandle::for_run`): the session its agent step opens and its
  history record take it, so `scheduled_action.claim_token` names the run in
  progress and nothing matches once the claim is released. A routine made
  from a chat, another session, the `CreateRoutine` tool or a session someone
  continues after its run ended stays top-level. One level: a sub-routine's
  run creates siblings under the same top-level parent, each recording its
  own creating run. `?key=` on create upserts within the parent (a unique
  index decides races; a key outside a run is 400 `KeyOutsideRun`). At most
  `MAX_ACTIVE_SUB_ROUTINES` (50) active ones per parent, counted under a lock
  on the parent row; a finished one-time one (`is_finished_once`: a `once`
  trigger with no next run) doesn't count, and the refusal is 409
  `TooManySubRoutines`. Switching a parent off switches its enabled
  sub-routines off and marks them `paused_by_parent`; switching it on resumes
  only those (`follow_parent`, also the code-upgrade pause in
  `pg_code_upgrades.rs`). Deleting a parent deletes its sub-routines with
  their grants and registry rows (`delete_action`; the foreign key's cascade
  is only the fence against a racing create). `POST
  /scheduled-actions/{id}/detach` ("Keep as my routine") clears the link. The
  list returns top-level routines; `include_children` adds their active
  sub-routines and `parent=` returns one routine's, active ones plus its
  newest 200 finished one-time ones. Finished ones accumulate without bound,
  so every read of active sub-routines repeats the predicate of the partial
  index `scheduled_action_active_children_idx` and never touches them; history rows carry `created`, the sub-routines that run created
  (`created_by_runs`). A sub-routine's run notification names its parent
  (`FinishedRoutineRun::parent_name`). Spans: `routine.create` (parent, run,
  keyed, outcome `created`/`updated`/`refused_cap`), `routine.follow_parent`,
  `routine.detach`.
- `src/domain/code_upgrade.rs`: before a run uses code checked against an
  older version (SDK or `StepContext`), it is checked again, and rewritten by
  a model only if that fails (once per routine and version,
  `scheduled_action_code_upgrade`); a
  failed rewrite pauses the routine. `sweep` does the same for every
  enabled routine when the harness starts after a release.
- `src/domain/event_trigger/github_selector.rs`, `payload_match.rs`: the
  `github` selector and the exact payload `match` GitHub filters take.
- `src/domain/event_trigger/property_selector.rs`: the `property` selector task
  property change filters take, matched on the values a change adds.
- `src/domain/event_trigger/describe.rs`: a trigger in words for a routine
  suggestion's card; a schedule it can't word reads as its cron.
- `src/inbound/axum_router.rs`, `src/inbound/kafka_consumer.rs`,
  `src/inbound/event_run_worker.rs`: the three inbound adapters.
- `src/domain/templates.rs` + `src/inbound/template_router.rs`: sharing a
  routine as a template and activating it as someone else's routine.
- `services/agent_harness_service/src/scheduling.rs`: the sole runtime host;
  this crate has no deployed binary.

## Scope

- Owns: scheduled-action and event-trigger CRUD, dispatch (in-process or
  tokio), run history, and live-update notifications over the connection
  gateway.
- Reading a routine, listing, run history, and mutations are owner-scoped:
  ID routes take a `ScheduledActionAccessExtractor` receipt and the domain
  loads the routine only for its owner (`granted_action`). Without a grant
  they answer 401; with a grant but not the owner, 404.
- Appearance writes atomically record history through the activity adapter without changing configuration revisions, scheduling state, or content timestamps; routine deletion removes that history in the same transaction.
- Templates: the owner shares a snapshot of a routine (keyed by the routine's
  ID) with its references marked as variables; publishing, reading, and activation
  require the caller's `enable-routine-sharing` PostHog flag. Missing flags,
  missing configuration, and failed evaluations return 404. Owner unsharing
  stays available. Activating creates the caller's own routine with `template_id`
  pointing back and the published appearance snapshot. Filling variables happens
  in the client.
- Event triggers follow the owner's `enable-event-routines` PostHog flag
  (`domain/event_rollout.rs`): saving one needs it, and dispatch cancels runs
  (`NotEnabled`) for owners without it. Pausing an event routine never needs
  it. A host that turns event routines on without PostHog configured gives
  every owner them (`DeploymentEventRoutines::Everyone`); a host with them
  off starts no event intake.
- Not here: the target being run (an agent turn, a routine's tool logic) →
  `crates/agent_session`, `ai_tools`; Jev condition evaluation → `crates/jev`.

## Boundaries

- Depends on: `agent_session`, `trigger_context`, `jev`, `channels`, `crm`,
  `databases` (its row events only), `models_databases` (the date
  trigger's view filter),
  `documents`, `github` (delivery fact and installation claims only),
  `macro_event_broker`/`macro_event_topics` (Kafka), `macro_db_client`.
- Used by: the web app's automations/routines UI and agent tooling, through
  the gateway.

## Recipes

- Add a new event trigger source: `src/domain/event_trigger.rs` →
  `src/inbound/kafka_consumer.rs` (if Kafka-sourced) →
  `src/outbound/event_content.rs` (decode payload) → test in the matching
  `test.rs` beside each file.
- Add an API route: `src/domain/service.rs` → `src/inbound/axum_router.rs` →
  `src/swagger.rs`.
- Change dispatch behavior: `src/outbound/pg_polling_dispatcher.rs` /
  `src/outbound/tokio_dispatcher.rs` → `src/domain/execution.rs`.

## Checks

- `cargo test -p scheduled_action` (`SQLX_OFFLINE` unset).

The host owns configuration in `services/agent_harness_service/src/scheduling/config.rs`.

## Startup

The harness gates cron polling and event intake on its shared HTTP listener.
`PgPollingDispatcherLifecycle::with_readiness` keeps due work unclaimed until
that listener is ready. Cancellation can stop the gate before startup finishes.

## Gotchas

- A task may pick a worker (`{"worker": {"worker_id": ...}}`, with no model,
  agent or apps) instead of a model or agent. It is not a
  program (`models::task_worker` detects it before `RoutineProgram::from_task`)
  and opens no session: `target_runner::WorkerRoutines` wraps the program
  runner and, through the `RoutineWorkers` port (wired by the harness only
  when workers are on), runs the worker as the routine's owner, with the firing as its input (trigger,
  and for an event its name and content), and the run is recorded as a
  `worker` execution resource. Hosts without it refuse worker routines on
  save (`WorkersDisabled`) and at run time. An update that omits `worker`
  is rejected when the stored task has one.
- A task's `mcp_servers` (beside a program's `steps`, or on an old
  single-agent task) are apps the routine requires, handed to its agent step;
  a program with apps needs one. The owner must have each connected:
  `TargetValidation` checks on save and `RoutineSessions::prepare` checks
  again on every run, then adds them to an agent limited to selected apps. An update that omits the key is rejected
  when the stored task has apps (`require_explicit_selection`).
- An agent target is any agent the owner may run: built in, their own, or
  one on a self-hosted runtime. `TargetValidation` authorizes it on save
  without contacting the runtime; `RoutineSessions::prepare` reauthorizes on
  every run, and an offline runtime fails that run in its history.
- Macro events store only ids, plus the GitHub pull request and account behind
  a task status change (`change_source`), and are read again, as the owner, at
  dispatch.
  GitHub deliveries can't be read again, so their event runs keep the bounded
  payload in `event_context`; access for them is the owner's installation
  claim, which needs a linked GitHub account and, for a personal installation,
  that the linked account installed it.
- Three row events come from `macro.databases`. `database.rows_added`:
  once per database webhook delivery. `database.row_added` and
  `database.row_changed`: from `database.tables_changed`, which names each
  table's touched rows (`IncomingEvent::references`, one reference per
  table and name that has rows, each with an id derived from the event's,
  `EventId::for_table`, so runs still deduplicate; removed rows and writes
  naming no rows start nothing). Who may start the last two is
  `require_row_writer`: a user acting for themselves through any
  credential (their session, an API key, a workspace worker's run, which
  arrive alike), never a bot actor, a write on someone's behalf, an
  unattributed write, or one inside an agent session's code-mode call
  (the envelope's `agent_correlation_id`); a worker run an agent asked
  for writes as that agent for its person, and a routine's writes, the
  worker runs it asks for included, carry `routine_id`. Each row event's filter must stand
  alone and name its databases in `ids`; `tables` may narrow it. The run
  reference keeps only ids (database, table, row ids, and the webhook for
  `rows_added`); a code step reads them in `trigger.item.database_rows`
  (`row_ids`, `more_rows`); access is the owner's view receipt on the
  database, and the agent reads the rows with its tools, told they are
  data.
- `pipeline.entry_added` and `pipeline.stage_changed` are row events of a
  CRM pipeline's table. Admission asks `PipelineChanges`
  (`outbound/pipeline_changes.rs`) what a person's tables-changed write
  (`IncomingEvent::person_tables_changed`, the same eligibility as the
  database row events) did to the pipeline its database backs, if any: the
  added and changed entries, and for each changed one its Stage label before
  and after when the write touched the Stage column (read from the version's
  journal entry). `pipeline_references` makes an added row an
  `entry_added` and a changed row a `stage_changed` only when its Stage
  differs after the write; any other edit starts nothing. The references are
  `EventSource::DatabaseRows` with `pipeline_id` (their entity, named in the
  filter's `ids`, checked with the owner's view receipt on the pipeline) and
  `stage_changes` (`from`, `to`, which a code step reads in
  `trigger.item.database_rows.stage_changes`). Their filters stand alone and
  take no `tables`. A pipeline write's event is marked `storage`, and
  `references` and `touched_tables` ignore it, so routines on the backing
  database (`database.row_*`, date columns) never run on pipeline edits.
  Without `with_pipelines` (tests, hosts that don't wire it)
  database writes are only database events.
- A `date_column` trigger (`domain/due_rows.rs`; stored as `trigger_type =
  'date_column'` in `trigger_config`, alone, never in `multiple`) runs a
  routine when rows of a table reach the date in a Date or DateRange column
  (a range at its start), for rows its optional view filter `when` keeps.
  The poller claims it like a schedule; `InProcessExecutor::take_due_rows`
  reads the rows through the `DueRows` port (the harness's
  `scheduling/due_rows.rs`, as the owner, checking on save that the column
  is a date column, the filter fits as a view's and the table holds at most
  `MAX_WATCHED_TABLE_ROWS`), takes the window after the stored boundary
  (`due_through_at`, `due_through_row`, `due_through_revision`) up to now,
  by date then row id and at most `MAX_ROW_IDS_PER_RUN` rows (past it the
  window ends at the last row handed out and the next check is now), and
  stores the new boundary and `next_run_at` in one statement fenced by the
  claim token, the configuration revision and the old boundary
  (`advance_due_window`), so no window is handed out twice. The next check
  is the next row's date or `RECHECK_AFTER` (5 minutes). A first check
  under a configuration watches from now, so switching a paused routine
  back on never runs rows late: the switch writes one skipped history
  record naming the rows that came due while it was paused
  (`record_missed_rows`, `ExecutionResult::missed_rows`, ids up to 100). A
  failed table read hands nothing out, looks again after `RECHECK_AFTER`,
  and writes a failed record once, then again only after a read that
  worked or an hour later (`note_due_read_failure`, `due_read_failed_at`). Due rows run as a
  `database.row_due` event (filters refuse the name); a check with none
  runs nothing (`NoRowsDue`). Any `database.tables_changed` for a watched
  table brings its routines' next check to now (`wake_due_rows`); a
  routine's own writes then find nothing, since its boundary moved past
  the rows it handed out.
- A routine has at most `MAX_WAITING_EVENT_RUNS` (10) event runs waiting to
  start, so a burst cannot queue unbounded billed runs. Past it, a row
  event folds its rows into the newest waiting run of the same event for
  the same table (`coalesce_rows`; at most `MAX_ROW_IDS_PER_RUN` ids, the
  rest counted in `more_rows`) and finishes as `coalesced`; any other event
  finishes as `backlogged`. Both keep their dedup row and write history.
- Every routine run, event-triggered included, is a `SessionSource::Routine`
  session, so its outside-app calls are unattended and refused until an
  owner approves the price (`agent_harness_service::outside_actions`). The
  harness runs event routines (intake, dispatch, management) only when
  `EVENT_ROUTINES_ENABLED` and `AMALGAMENT_OUTSIDE_ACTIONS` are both on
  (`scheduling::config::Config::event_routines_active`); with only the first,
  it logs one error naming both and keeps them off.
- A `property` filter needs the event's `property_change` (the property and the
  option or entity ids it gained), so runs of routines with one keep it in
  `event_context`; other runs drop it (`EventFilters::run_event`). Free text and
  dates are never kept, so those properties only support any-change filters.
- Enabling a GitHub trigger needs the owner's GitHub link
  (`with_github_links`); without it the service returns `GithubNotLinked`.
- GitHub presets do not configure subscriptions: use `../github/README.md`
  and `../github/app-webhooks.json` for App registration and permission approval.
  Keep event names open so new subscriptions need no routine parser changes.
- `TODO.md` tracks open follow-ups (unified history list, delete schedules,
  sharing/permissions) — check it before assuming a listed gap is unintentional.
- A new configuration field needs `#[serde(default)]` in `ActionConfiguration`
  and an `Option` in `ActionConfigurationUpdate` that keeps the stored value
  (both reject unknown fields, and older clients omit it), plus every query in
  `pg_scheduled_action_repo.rs` and the event-run claim in `pg_event_run_repo.rs`,
  which builds its own `ScheduledAction`.
- A `once` trigger (stored as `trigger_type = 'once'`, or inside `multiple`)
  runs a single time at `at`, kept to whole seconds. A past `at` is due as soon
  as it is saved, unless the stored routine already consumed it (its
  `next_run_at` moved past `at`), so edits and re-enabling never re-run it.
  After the run `next_run_at` is NULL and the routine stays, shown as completed.
- The `cron` iterator walks local time: in an hour repeated when clocks go
  back it yields both passes of each time, interleaved, so UTC times step
  back. A repeated local time fires once, on its first pass (classic cron):
  `Schedule::firings` drops the second, `next_firing_after` gives the next
  firing strictly after a time, and `fires_too_often` measures gaps on the
  sorted firings. Never take `.after(..).next()` alone.
- `PgPollingDispatcher` polls every 30 seconds but wakes earlier for the first
  not-yet-due row a poll saw and for the `next_run_at` of enabled creates and
  updates sent on its in-process `DispatchEvent` channel. Every harness instance
  runs a dispatcher beside the API, so the instance that saved a near-term
  routine runs it within about a second; the claim stays fenced to `next_run_at`.
- Create and update bodies are `ActionConfiguration` and
  `ActionConfigurationUpdate`, with `trigger` required; the cron-only body with a
  top-level `schedule` is gone. Rejections return serde's message, which names
  the field. Cron schedules have 6 or 7 fields.
- The list response carries each routine's `last_run`, its latest finished
  run record (what each step did), so clients can flag failures and say what
  it did; single reads omit it. Every finished run is
  reported to the owner by the host's `RoutineRunObserver`
  (`services/agent_harness_service/src/scheduling/routine_run_notifications.rs`)
  as an inbox-only `routine_run_finished` notification.
- `template_id` is a plain pointer, not a foreign key: activated routines keep
  it after the template is unshared or its source routine is deleted.
- `run_visibility` is copied onto each run's agent session when the run is
  prepared, so changing it affects later runs only.
- An event stamped with a `routine_id` (a routine run's write, even one
  operating as its owner) never starts a routine: `IncomingEvent::normalize`
  rejects it as `RoutineWrite`, for any routine, so two can't trigger each
  other. Mail received, internal hops and sync-service document edits carry
  no stamp.
- `EventReference` rejects unknown keys, so a replica still on older code can't
  read a run row with a new key: write a new optional key only when it is set.

## Related

- Rules: `.agents/rules/rust/architecture.md`, `.agents/rules/rust/guardrails.md`
