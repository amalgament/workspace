# ai_tools

## What it is

Part of AI: assembles every domain crate's AI tool implementations into
the one `AsyncToolCollection` every AI surface (chat, agent sessions, MCP)
calls through, plus the cross-cutting tools (search, deferred
execution, display) that don't belong to a single domain.

## Start here

- `src/lib.rs`: the composition point — imports each domain crate's
  `inbound::toolset` module and builds the combined `AsyncToolCollection`
  and frontend schema set.
- `ReadAgentSession` is eager across chat, agent sessions, and MCP, and is also
  in the base toolset every host and memory research share; keep its
  registration covered by the host tests.
- `src/search.rs` / `src/search_tools.rs`: cross-entity search tools.
  Databases are not in the search index: with no `entityTypes`, NameSearch
  also matches the names of the caller's databases and their tables
  (`search/search_service/databases.rs`) and of the apps they can open
  (`search/search_service/apps.rs`), and lists those hits first, each with
  its `databaseId` or `appId` and the next call.
- `src/workspace_map.rs`: the workspace map a turn's context carries (the
  caller's databases with ids and tables, the apps built in the workspace
  with the data and actions each declares, connected apps, code projects and
  sites), from four list reads bounded at 1.5 s each, rendered within
  `MAP_BYTES` (2 KiB) and cached per person for a minute
  (`shared_cache`). Any runtime renders it through `WorkspaceMapSource`,
  which `ToolServiceContext` implements; a map missing a part is not kept.
- `src/deferred.rs`: tools whose result arrives after the turn (long-running
  work).
- `src/tool_context.rs` + `src/tool_context/`: per-tool context extraction.
- `code_projects::inbound::toolset` adds repository authoring tools to chat,
  agent sessions, channel bots and public MCP, only in a process that called
  `mark_code_projects_wired()`. The harness calls it where it hands over the
  service, when code projects are enabled; with the switch off no host is
  offered the tools. No tool publishes or approves.
- `WebSearch`/`WebFetch` are offered only where `web_search_wired()`
  (`TAVILY_API_KEY` set and not blank, decided once at startup); otherwise
  `tools_for_inner` drops them from every host and the prompt says web search
  is not available. Tests pass the flag explicitly.
- `CaptureSite`, `ReadSiteCapture`, `ComparePage` and `ImportSite` are
  offered only where `site_capture_wired()` (both `BROWSER_RUN_*` settings,
  decided once); otherwise `tools_for_inner` drops them from every host.
  `ReadSiteStyle` needs no browser and is always offered.
- `src/editing_mode.rs`: which editing-worker tools a host offers, from the
  process's AI editing state (`AI_EDITING_MODE`: `off`, `mechanical`, `full`;
  `documents::domain::editing_mode`). `tools_for_inner` calls it to drop the
  tools the worker cannot serve, make `ReplaceDocumentContent` eager where
  `EditDocument` is not offered, reword descriptions that name a dropped
  tool, and strip the matching prompt lines. `tools_for_all_capabilities`
  always runs as `full`. Tests in `src/editing_mode/test.rs` pin all three
  states on every host and in code mode; a new tool that needs the worker
  goes in `prompt::ai_editing`'s lists.
- `src/import_workspace.rs`: `ToolEntityCreator` as the import crate's
  `WorkspaceWriter` (folders, documents, tasks, databases as Macro AI for the
  user), sharing its document/task paths with `EntityCreator`; Notion bodies
  go through `DocumentCreator::create_notion_markdown`. `share_with_team`
  shares a folder through `ProjectService::edit_project` (edit level) and a
  document through `DocumentService::set_team_share`. Notion pages and tasks
  are created with their page's dates (`NewDocumentMetadata::created_at` /
  `updated_at`), and folders through
  `ProjectService::create_project_dated_by_contents`, so the copy keeps
  Notion's dates. Notion tasks are created unshared and reached through their
  shared folder, while single tracked tasks (Linear) stay team-shared at
  creation.
- `src/import_mapped.rs`: `with_mapped_import`, which gives an import
  service imports through a mapping when connections go through Composio,
  reading with a counted proxy and funding proposals through
  `ImportJobs::funding`.
- `src/import_purchases.rs`: `PlatformImportPurchases`, the import limits'
  answer to whether an organization bought credits, asked of the platform
  through the authentication service (`amalgament_import_check`) and cached:
  a purchase for good, anything else for a minute. An outage keeps the free
  allowance.
- `src/import_jobs.rs`: `ImportJobs`, the shutdown token and tracker every
  host passes to `build_tool_service_context_from_env` (or its own import
  service) and calls `hand_over` on at shutdown, so running Notion imports
  release their runs to another process. Those hosts build the import ledger
  with `build_import_repo`, which wires agent-session notifications so the
  session presenting an import's review hears when its plan is ready and
  when its write ends.
- `src/build_plan/blueprints.json`: the starters the web "Build something"
  dialog offers (name, description, prompt). No Rust reads it: build plans
  and their review went with upstream's typed reviews.
- `src/bin/gen_tool_schemas.rs`, `src/bin/gen_ai_request_schemas.rs`:
  schema-generation binaries the frontend consumes.
- `src/test.rs`: host capability tests confirm chat and agent sessions expose
  database query, saved query, document, and sharing tools for native dashboards.
- `src/tool_context/trash.rs`: the trash tools (`MoveToTrash`, `RestoreFromTrash`
  from `projects`) over the project, database, form, pipeline and app services the
  other contexts run on. Documents and pipelines have no restore capability
  of their own, so `ToolDocumentTrash` and `ToolPipelineTrash` make the call
  their HTTP routes make (`revert_delete_document`, `PipelineService::set_trashed`)
  on an owner receipt.
- `src/list_workers.rs`: `ListWorkers`, over `WorkerService::list` as
  `GET /workers`; registered for every host on the workers context.
- `src/tool_context/apps.rs`: the apps tools (`CreateApp`, `ReadApp`,
  `EditApp`, `ListApps` from `workspace_apps`) over the host's pool, access checks and
  Soup; registered in `base_toolset`, so every host gets
  them, all without a review step.

- Team access changes (`InviteOutsideTeamMember`, `MakeTeamAdmin`,
  `TurnOnDomainAutoJoin`, `RemoveMember`) never apply without a person:
  `tools_for` registers them as user tools on agent sessions and as
  settings-link tools (changing nothing) on chat, channel bots and MCP;
  `src/test.rs` pins it.
- `tools_for` drops Anthropic's server tools (WebSearch, WebFetch,
  BashCodeExecution, TextEditorCodeExecution) and their prompt lines under
  prepaid AI (`anthropic_server_tools_configured`): their per-use fees have
  no hold.

## Scope

- Owns: assembling the toolset and the handful of tools with no single
  domain owner (search, deferred, self-knowledge, display).
- `Subagent` was removed: it was a one-shot completion with no tools. Its
  schema survives only as `schemas::subagent`, so saved chats still render.
  `ReadActivity` was removed the same way (`macro.activity.mine()` covers it);
  its schema survives as `schemas::read_activity`.
- Not here: a domain's own tools — those live in that domain crate's
  `inbound::toolset` (e.g. `forms`, `agent_session`) and are
  only wired in here.

## Boundaries

- Depends on: nearly every domain crate with tools (`forms`, `dashboards`,
  `agent_session`, `anthropic` (code execution), `web_search` (`WebSearch`,
  `WebFetch` via Tavily), `initiative`, `collab_surface`, `favorites`,
  `messages`, `routines`, `ai_billing`, `ai_usage`, `ai_toolset`, `agent`),
  plus `bot_id`, `attachment`, `static_file`.
- Used by: `document_storage_service`, `agent_harness_service` (session
  tools, cognition, and public MCP).

## Recipes

- Add a tool to an existing domain: implement it in that domain crate's
  `inbound::toolset` → it's picked up automatically via `src/lib.rs`'s
  existing import — no change needed here unless it's cross-domain.
- Add a cross-domain tool: new module in `src/` → register in
  `src/lib.rs`'s toolset assembly → regenerate schemas (see Checks).

Canvas tools come from the Documents subtoolset and inherit its worker client,
admission and usage recorder in every host. ApplyCanvasEdits uses the same
edit capability but calls no nested model and emits no additional model charge; no new context or env vars are needed.

## Tool contracts

- Session user-tool finishers authorize the final edited arguments after review; preserve the selected account through confirmation and never approve an earlier draft then execute a changed one.

- Executable toolsets exclude legacy chats in every host and code mode. Keep historical parsing compatibility only in `frontend_compat.rs`; never merge it into provider schemas.

- `src/memory.rs` wires private memory tools and read-only research; `src/bin/memory.rs` runs awaited one-user generation.

## Checks

- `cargo test -p ai_tools` (`SQLX_OFFLINE` unset).
- After adding/changing a tool: `cargo run -p ai_tools --bin gen_tool_schemas`
  and `--bin gen_ai_request_schemas` to refresh generated frontend schemas.
- `DisplayResults` decodes its view with `dynamic_ui` and returns it; readers render the result, never the arguments. Its schema comes from `dynamic_ui::View`.

## Related

- Rules: `.agents/rules/rust/architecture.md` · Skill: `create-ai-tool`

One-click CRM imports register `import_crm::crm_readers` (HubSpot, Pipedrive,
Attio, Salesforce, Close, GoHighLevel) and `import_crm::CrmImportWriter` in every host; the
writer creates pipelines, companies, contacts and entries through the pipeline
workflows and `CrmTransferRecords` as Macro AI for the user.

Reviewed Linear/Jira imports also register read-only tracker connections in every
host. `src/import_trackers.rs` creates stable-id tasks via ordinary markdown and
projects via `InitiativeServiceImpl::create_imported`, with Macro AI attribution;
project, parent and label writes pass through the owning property services.
