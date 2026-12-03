# workspace_apps

## What it is

Part of built things: the app workspace item. An app is a custom screen the
AI writes for a person, stored as versioned HTML, CSS and JS plus named
`workspace_query::QuerySpec`s. It stores code and questions, never records.

## How it works

Every edit or restore saves a new row in `app_versions`; `app_entities`
points at the current one, and `add_version` only lands while the app is
still at the version the edit started from, so a stale edit never hides a
newer one. Reading an app checks the same two gates as dashboards: the
`entity_access` receipt (`AppAccessLevelExtractor`) and the team rule (a team
app opens only for that team's members, a teamless one only for its owner).

Each version carries a manifest (`AppManifest`): the databases and tables it
reads and writes, and flags for contacts, companies, tasks, task creation,
documents and projects. Saving a version checks it against what the saver can
open (the `AppData` port; DSS and the AI tools wire `DatabasesAppData`), fills
in database names, and refuses a named query that reads anything undeclared.
A viewer who did not save the current version must allow its manifest first
(`POST /apps/{id}/consent`, stored in `app_consents` as the manifest's rights
without names); a new manifest needs a new consent, a code-only edit keeps it.
When someone else's version replaces yours, your consent to the manifest you
saved is recorded, so a teammate's code-only edit never makes you allow again.
`AppDetail.consented` says whether the viewer may run it now; until then query
runs answer 403 `undeclared`.

The web host (`apps/web/src/features/block-app`) runs the code in a frame
sandboxed without `allow-same-origin`, under a content policy with no
network. The frame reaches data only through the host's postMessage bridge,
which calls workspace APIs as the viewer. The calls served here are the
app's named queries (`POST /apps/{id}/queries/{name}`: one of the app's own
stored queries, never one it sends) and its row reads and writes
(`POST /apps/{id}/rows/read|add|update`). Rows go through the `AppData`
port: `DatabasesAppData` reads with `DatabasesSql::read_within`, whose
catalog holds only the manifest's tables of that database and no platform
tables, and writes with the viewer's own edit receipt. Every one of these
calls checks the viewer's consent and the manifest, and asks the
`QueryRateLimit` port first: DSS wires `SharedQueryRateLimit` over the Redis
`rate_limit` crate (120 calls per viewer per app per minute, shared by
queries, rows and actions, 429 `rate_limited` past it); the AI tool hosts
run actions for RunAppAction under the same shared limit, which each host
hands in as a `DynQueryRateLimit` (`LocalQueryRateLimit` only in tests and
the offline memory CLI); `NoQueryRuns` refuses every call, for hosts that run
none. RunAppAction records its writes and tasks as the agent the tool host
acts as (`AppsToolContext::actor`, set by `ToolServiceContext::with_actor`,
the Macro AI bot for MCP clients and API keys), for the person; a page's own
press records none, and the HTTP route takes a program's agent from its
receipt.

Pages (`AppManifest.pages`, `domain/pages.rs`) are a website app's addresses: each `{path, title, description}`, checked on save (`check_pages`: `/` or lowercase words between slashes, unique, a title). Not a right. The frame's `workspace.page()` and `workspace.navigate(path)` (`PAGE_HELPERS` in the web `srcdoc.ts`) keep the page inside the frame in the workspace (a srcdoc frame has no address to read or push); the published runtime gives each page its own address and title. `page()` answers at once (`workspace.page().path`, as the CreateApp guide shows; still thenable for code that awaits it), and `navigate` sets the path before it fires `workspace:navigate`.

Named actions (`AppManifest.actions`, `domain/actions.rs`) are what an app's
buttons do: each one row write (`addRow` or `updateRow`) to a table `writes`
declares, its inputs mapped to columns. `check_actions` refuses one on save
that writes an undeclared table, reuses a query's or built-in's name, or
writes a column twice. `POST /apps/{id}/actions/{name}` (`run_action`) runs a
declared action, a named query, or the built-in `addRow`/`updateRow` over the
manifest's writes, as the viewer after `admitted` (consent and limit);
inputs are converted by the column's type from `AppData::sample_tables`
(`plain_cell`). `GET /apps/{id}/actions` lists them (`listed`). The app frame
calls the same route through `workspace.runAction`, and the `ListAppActions`
and `RunAppAction` tools call the same service methods, so a button never
works only when clicked. Actions are not rights (`rights()` drops them).
A `createTask` action (needs `createTasks`; `action_task`) makes a task
through the `AppTasks` port instead: DSS wires
`outbound::document_tasks::DocumentAppTasks::as_viewer` over its document
creator (the button's viewer creates it), the AI tool hosts
`ToolAppTasks::over` (the AI bot for the person); other hosts keep
`NoAppTasks`, which refuses. The built-in `addRow`/`updateRow` stay open
alongside declared actions.
Contacts, companies and tasks still go through the web host's own handlers,
held to the manifest by the bridge.

EditApp takes `edits` (`inbound/toolset/app_edits.rs`): exact-block
replacements of html, css, js or the manifest (matched against its compact
JSON, spacing between tokens ignored), each of whose `oldText` must appear
once; any miss saves nothing. Whole parts still replace a part. Its result's
`restorePoint` is the base version; `RestoreApp` calls `AppService::restore`
after checking `baseVersion`.

Test runs (`domain/app_test.rs`): `TestApp` loads the current version in a
browser behind the `AppTestRunner` port and runs the AI's steps;
`ViewerBridge` answers the frame's bridge calls through the same
`AppService` methods as the viewer. A test adds rows (recorded per run, in
process, for a day; at most `MAX_TEST_ROWS`), changes only rows it added,
skips createTask, createDocument, download, print and copyText, and does not
serve listTasks, listContacts, listCompanies or showFile yet. `AppTester`
keeps runs for `RemoveAppTestRows` (`AppData::delete_rows`, a `Remove` tool,
so it always asks). Its service should write through `OnBehalfOf`, so test
rows never start row-triggered routines. TestApp never restores; a
rollback is a separate RestoreApp call (destructive, so it asks), which
passes its `baseVersion` into `AppService::restore` so the compare-and-swap
refuses it if anything newer landed. The runner is `outbound::chromium_test_runner` (feature
`test_runner`): one WebSocket per run, over a Unix socket (`unix:` address;
it refuses anything there but a socket) to the `app_test_runner` container
(`services/app-test-runner`, `docker/app-test-runner.Dockerfile`), which
renders the version with the web app's own `wrapperDocument`, refuses every
request, sends each bridge call back over the socket and kills its browser
after the run; runs are one at a time per process (a semaphore) and a run
the container turns away as busy (close 1013) is tried again. `ai_tools`
wires it in `build_apps_tool_context` when `APP_TEST_RUNS_ENABLED` is
`true` (only the Amalgament harness, which alone mounts the runner's socket
volume) at `AppTestRunnerUrl`; frames are capped at 4 MiB and messages per
run, and the bridge caps its calls (`MAX_BRIDGE_CALLS`), argument size and
every report list. A browser that fails still returns a failed report with
its run id and rows; every other host keeps
`AppsToolContext::testing` `None`, so TestApp answers `NO_TEST_RUNS`.

## Start here

- `src/domain/service.rs`: the gates, validation, versions and query runs.
- `src/domain/models.rs`: app, version and API shapes and their limits.
- `src/inbound/axum_router.rs`: `/apps` routes (DSS mounts them).
- `src/inbound/toolset.rs`: `CreateApp`, `ReadApp`, `EditApp`, `ListApps`,
  `ListAppActions`, `RunAppAction`, `RestoreApp`, `TestApp`,
  `RemoveAppTestRows` and the SDK
  reference (`SDK_REFERENCE`), carried once by CreateApp's description; EditApp
  points to it, so a tool listing pays for it once.
- `src/example.rs`: the built-in client intake app, served by
  `POST /apps/examples/intake-board` and used in tests.

## Scope

- Owns: `app_entities`, `app_versions` (with each version's manifest),
  `app_consents`, app grants (owner; team view for `team`, team edit for
  `team_edit`), the apps AI tools and the example app.
- Not here: reading records → `crates/workspace_query`; access rules →
  `crates/entity_access`; the sandbox, bridge and SDK →
  `apps/web/src/features/block-app`.

## Boundaries

- Depends on: `workspace_query`, `entity_access` (`AccessibleApps`,
  `get_user_team`, `AppAccessLevelExtractor`), `entity_access_db_utils`
  (grants), `ai_toolset` (feature `ai_tools`), `databases` ports and
  `models_permissions` (feature `databases`, for `DatabasesAppData`, which
  also shares a database with its team through `DatabaseSharingService`).
- Used by: `services/document_storage_service` (routes), `crates/ai_tools`
  (tools in every host).

## Checks

- `cargo test -p workspace_apps --all-features` (needs `DATABASE_URL` to a
  local Postgres; `sqlx::test` migrates a fresh database per test). The
  router tests run real access checks and the real Soup repository over
  `crates/workspace_query/fixtures/workspace.sql`.

## Gotchas

- Row writes (`AddAppRow`, `UpdateAppRow`, `UpsertAppRow`) read `cells` as an
  object keyed by column id or as a list of `{column, value}`
  (`models_databases::cell_writes`); the reference text shows the object.
  The app routes take them through `RowBody`, which answers a body that
  does not fit as `invalid` (400) with serde's own words for the field, so
  the app's promise rejects with the reason.
- The cell shape is versioned by `AppManifest.cells`. Only a version
  with `cells: "labeled"` reads the labeled shape below; a version without
  it (every app saved before) reads the raw shape exactly as before (a select
  cell is its option ids, a date its RFC 3339 instant). `AppRows.raw_rows`
  holds that copy (never serialized) and `AppRows::in_shape` picks one; the
  workers rows route always serves raw. `CreateApp` sets labeled, `EditApp`
  sets it when it sends new js with a manifest (`edited_manifest`), an
  explicit value wins, and an edit with no manifest leaves the stored one
  (cells included) untouched.
  `cells` is not a right (`rights()` drops it), so it never asks for consent,
  and it is left out of the OpenAPI schema (`schema(ignore)`).
- Labeled `readRows` cells (`DatabasesAppData::rows`): a select
  cell is `{id, label, ids, labels}` (any select, single or multi, since a
  result column does not say which), a date at UTC midnight is the
  calendar day `YYYY-MM-DD` (how the grid stores a day), any other date its
  RFC 3339 instant, and `columnInfo` gives each column's type and a select's
  options. Writes take an option id or its exact label (the bridge passes
  `{id}` or `{label}`; `OptionRef` matches labels without regard to case).
- `CreateApp`/`EditApp` return `tables`: each declared table sampled as the
  saver (`AppService::sample_tables`, `SELECT * ... LIMIT 1` per table, at
  most `MAX_SAMPLED_TABLES`, not rate limited), so the model sees real
  cells. A failed sample never fails the save. They also strip a
  `<![CDATA[ ... ]]>` wrapper around html, css or js and say so in `notice`.
- SQL here uses runtime `sqlx::query`, so it needs no offline cache entry.
- Sharing is `private`, `team` (the team can use it) or `team_edit` (the
  team can use and edit it), stored only as the level of the team's direct
  grant (view or edit); there is no sharing column. Sharing changes are
  owner-only even through PATCH or EditApp; edit receipts are not enough.
- Sharing an app shares its data (`AppServiceImpl::share_data`). When the
  owner shares it with the team (create, PATCH or EditApp `sharing`, again
  to retry), or anyone saves or restores a version while it is shared, the
  team gets each database the current manifest declares: view for one it
  only reads, edit for one it writes (`AppManifest::data_needs`). Declaring
  a write needs edit on that database (`AppData::can_edit_database`), so a
  viewer cannot ask for edit. A team grant already at that level or more is
  left alone (`AppRepo::database_team_level`); otherwise it is raised with
  the saver's own rights through the databases service's canonical team
  share (`AppData::share_database_with_team`), which only the database's
  actual owner may change.
- A database the saver cannot share is never shared by anyone else. Its
  owner, only when on the app's team (`AppRepo::database_owner`), is asked
  in their inbox (`DataShareRequests`; DSS and the tool hosts wire
  `outbound::notify_owners::NotifyDatabaseOwners`, an
  `AppDataShareRequested` notification filed under the app's team, since the
  notifications inbox lists team groups and never database ones; Home's work
  feed lists neither), and it is
  reported `pending_owner`
  with the owner's display name or "its owner", never an email or user id.
  An owner off the team is reported `skipped`/`not_owner`. The notification
  id is `data_share_request_id(app, database, level)`, so each request is
  sent once however often it is saved. The inbox row's Approve calls
  `POST /apps/{id}/data-share/approve`, which re-checks that the app is
  still team-shared and needs that database at that level, and that the
  caller owns it and is on the team.
- The outcome is `AppDetail.sharedData` and the tools' `sharedData` /
  `sharedDataNote`; `GET /apps/{id}` of a shared app lists the databases the
  team still cannot use. Making the app private never revokes grants.
- Opening a shared app heals what the team still lacks only for someone
  who already consented (`AppServiceImpl::open_shared_data`): when the
  opener owns both the app and the database, `GET /apps/{id}` runs the same
  `share_one` a save runs and leaves out what it shared, so an app shared
  before its data was gets its data on its owner's next open. The app's
  owner alone only asks the database's owner (once). A database owner who
  does not own the app is never shared for by opening it, since opening is
  not consent: their inbox gets the request to Approve, and they are never
  told to wait for themselves. An open whose data the team already has only
  reads each grant. The web leaves a waiting or skipped database out of
  "Also shares".
- Restoring a version whose stored manifest names a database the restorer
  cannot open answers 403 `data_unavailable` with the database's name, so
  the web says which one and to ask the owner.
- Versions are stored with `source_version`; readers refuse any value but
  `SOURCE_VERSION`.
- A version saved before manifests has an empty one: its queries are refused
  until someone edits it with a manifest. Restore re-checks the old manifest
  against the restorer.
- Not a Soup kind and not favoritable; `GET /apps` is the catalog, which the
  web merges into Drive, Quick Access and the sidebar rail. Not being in the
  search index, apps reach the AI through `ai_tools` instead: the workspace
  map lists the most recent ones (`AppService::outlines`: name, id, the
  databases and actions their current version declares) and NameSearch
  matches their names (`search_service/apps.rs`).
- An app has a trash (`app_entities.trashed_at`): `PUT /apps/{id}/trash`
  (`{trashed}`, owner) and `AppService::set_trashed`, which MoveToTrash and
  RestoreFromTrash call (`ai_tools` `ToolAppTrash`). The repository's `get`
  and `list` leave trashed apps out, and `get_version` and `list_versions`
  serve a version only while its app is out of the trash, so a trashed app
  opens for no one and every other call (a published page and an open frame
  included) answers 404; restoring brings back its grants and
  versions untouched. `DELETE /apps/{id}` still deletes for good, and only an
  app that is not in the trash.
- Besides the team, an app can be shared with channels
  (`AppService::share_with_channels`, owner only; UpdateSharing's `channels`
  through `ai_tools` `ToolAppShares`): a direct message shares it with that
  one teammate, through `entity_access` channel grants as a document is.
  `AppRepo::share_with_channels` does it all in one transaction under the
  app's row lock (the lock `add_version` takes, so no edit lands between):
  it locks and checks each granted channel (the owner in it, every member on
  the app's team; the channel row `FOR UPDATE` against a new participant,
  participant and `team_user` rows `FOR SHARE` against leaving), refuses with
  nothing written otherwise, writes the app's grants, and raises each
  database the current version declares for the channel to the level it
  needs where the owner owns it, under the database row lock the databases
  service takes and never lowering a grant
  (`entity_access_db_utils::channel_share::raise`). Locks go app, channels,
  participants, team rows, databases, each kind in one statement in id order
  over sorted, unique ids, so two shares never deadlock. A skipped database is
  named in the tool's answer; no owner is asked, unlike the team share. A
  teamless app is not shared.
- A viewer who has not allowed the current version gets RunAppAction's
  plain refusal (`not_allowed_words`): who must allow it (the person the AI
  acts for, or a routine's owner), how (open the app, press Allow), and that
  nobody can allow it for them. An approval card that asks them in place,
  and runs the action once they allow, is not built yet.
- The tools return a `mention` tag and tell the model to link the app with
  it; they never claim the app opened. The web resolves the chip through
  `GET /apps/{id}`.
- Another flow that builds an app (such as a chat build plan) calls the
  `CreateApp` tool or `AppService::create`; there is no second create path.

## Related

- Design: `docs/amalgament-built-things.md` · Sibling: `crates/dashboards`
