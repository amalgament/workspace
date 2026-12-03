# What people build in the workspace (design)

Status: approved 2026-11-05 (dashboards first). Built so far: the query
layer (`crates/workspace_query`), the dashboard item (`crates/dashboards`,
`apps/web/src/features/block-dashboard`) without live refresh, AI
building: dashboard tools, and reviewed build plans that create a database,
its form, a dashboard over it and a routine reading it in one approval
(`crates/ai_tools/src/build_plan`, `docs/agent-guide/build.md`), and the app
item (`crates/workspace_apps`, `apps/web/src/features/block-app`):
AI-written, versioned screens in a no-network sandbox that reach data only
through a host bridge running the workspace's APIs as the viewer.

The workspace is where a business already keeps its documents, tasks, CRM,
email, calendar and channels. What sets Amalgament apart is what people build
on top of that: dashboards, workflows and apps, made by asking the AI, that
stay true to the business's data.

## Rules every built thing follows

1. **Grounded.** A built thing never copies data. It stores a question (a
   query) and answers it from the live workspace each time, through the same
   permission check the workspace uses. A viewer only ever sees what they may
   see.
2. **Current.** Every built thing knows which data it reads and refreshes
   when that data changes. Nothing quietly goes stale.
3. **Traceable.** Every number and claim shows where it came from and when
   it was computed, with a link to the underlying records.
4. **Exact where it can be.** Numbers come from queries (counts, sums,
   filters). AI writes the summary around them and cites the rows; it never
   produces a figure on its own.
5. **Contained.** Nothing a built thing does reaches outside its organization
   unless the organization approved that path (see "Other workspaces").

## What already exists in the workspace (Macro)

| Piece | What it gives us | Where |
|---|---|---|
| Databases | Typed tables; CRM and Forms already sit on them | `crates/databases` |
| Access-checked listing | One permission rule for every entity read (ListEntities, soup) | `crates/soup`, `crates/entity_access` |
| AI projections | AI-made views of a person's data, cached; regenerated on demand or when cold | `crates/ai_projections` |
| Routines | Scheduled and event-triggered automations with run history | `crates/scheduled_action`, `crates/routines` |
| Live updates | Record changes become per-user live patches (Kafka) | `crates/soup_realtime` |
| Agent tools and MCP | The AI already reads and writes workspace data through tools | `crates/ai_tools`, harness `/mcp` |

EveryApp hosts apps behind a Gateway that makes every
outside call itself, so apps never hold keys, and already trusts the
platform's sign-in.

## The design

### 1. One query layer

A small "workspace query" service: named, typed queries over workspace
entities (tasks, deals, contacts, documents, emails, events, database rows),
always run as the viewing person through `entity_access`. It is the only way a
built thing reads data, and it records each query's inputs (which entity
types and which team) so changes can be matched to it. Exposed to the web
app, to the AI as a tool, and to apps through the Gateway.

### 2. Dashboards

A new workspace item, next to documents and tasks. A dashboard is a list of
widgets; each widget is a query plus how to show it (number, table, chart,
list) plus an optional AI note. Built by asking ("show my open loans by stage
and what changed this week"); the AI picks queries, never invents numbers.

Live: when a record a widget depends on changes (the same Kafka events
`soup_realtime` already uses), only that widget recomputes. Each widget shows
"as of" and a link to its rows. `ai_projections` becomes the AI-note part,
invalidated by the same events instead of only when cold.

### 3. Workflows

Built on routines: a trigger (schedule, or a record event such as "a task
moves to Done" or "an email from a client arrives") and steps (query, AI step,
create or update a record, send a message). Anything that leaves the
workspace (email, a message, an outside API) waits for the person's approval
unless they marked the workflow as trusted. Every run is recorded and its AI
use is charged to credits.

### 4. Apps (EveryApp, inside the workspace)

Apps open inside the workspace as a panel or page, not a separate site. An
app reads and writes workspace data only through the query layer, with a
token that carries the person's own permissions and the scopes the app was
granted, never more. Apps are workspace items: shared, permissioned and
removable like documents. Outside services are reached only through the
Gateway's connections.

### 5. Other workspaces

No built thing reads another organization's workspace directly. Two paths,
both controlled by the data's owner:

- **Shared spaces.** Like a shared channel: both organizations opt in, and
  each side sees only what is put there. Either side can leave.
- **Installed tools.** A tool one organization builds can run in another only
  after that organization installs it and approves the scopes it may touch,
  like approving an app's permissions. Revocable at any time; every action is
  logged in the installing organization.

## Order of work

1. Query layer, with the permission and team-scope tests carried over from
   the memory work (the access fixtures in `soup/fixtures`).
2. Dashboards: item type, widgets, live refresh, provenance.
3. Apps inside the workspace: panel, scoped token, Gateway path to the query
   layer.
4. Workflows on routines, with approvals and credits.
5. Shared spaces and installed tools.

Each step ships behind a setting and gets tests that fail without its
permission and freshness guards.
