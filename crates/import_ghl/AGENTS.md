# import_ghl

## What it is

Read-only GoHighLevel (HighLevel) snapshot of one location for the
one-click CRM import in `crates/import`: contacts with do-not-contact state,
tags, the custom fields an import chose and (when chosen) tasks, opportunity
pipelines with stages, and opportunities (as deals). Users, businesses and
contact notes are not read (see Gotchas).

## Start here

- `src/client.rs`: `GhlRead` (every request the import may make) and
  `GhlRead::tool` (the `highlevel_mcp` tool each runs), `unwrap_answer`
  (a tool answer to HighLevel's own JSON), `GhlConnections` (the
  `CrmConnections` adapter, app slug `highlevel_mcp`).
- `src/settings.rs`: `GhlSettings`, the deployment's pace.
- `src/snapshot.rs`: HighLevel records to the shared `Snapshot`.
- `fixtures/snapshot.json`: synthetic responses in HighLevel's documented
  API v2 shapes, backing the tests (answered by a fake tool executor); one
  listed contact also carries the get-contact `dnd` and `dndSettings` shape.
  Its users, businesses and notes bodies are kept but never asked for.

## Boundaries

Reads only, through the user's connected-app grant (a private integration
token the user pasted, held by Composio). Writing belongs to `import`;
credentials to `pipedream_mcp`.

## Checks

- `cargo test -p import_ghl`

## Settings

What a read copies is the person's choice for that import
(`import_crm::model::ReadOptions`, from `ImportFromCrm`'s `plan`): the custom
field keys or ids whose values are copied (none by default; skipped fields
are named, never valued, in a plan warning) and whether notes and tasks are
read (off by default; off, they are never requested). Nothing about what is
copied is a deployment setting, so one organization's choices never apply to
another's. A count-only look first is `CrmConnections::preview` (custom
fields and pipelines, then the first contacts and opportunities page for
`meta.total`): field names only, nothing kept, no checkpoint claimed.

The deployment sets only the pace, `GHL_IMPORT_INTERVAL_MS` (default 500,
never under 120), read once by `ai_tools::import_crm::crm_readers`; an
unreadable value keeps the default. The first 429 always stops a read.

## Gotchas

- The first 429 stops the read (`RATE_LIMITS_BEFORE_STOP`, through
  `import_tracker`'s `Connections::with_rate_limit_stop`) with
  `CrmError::Stopped`, no retry and no hold; pages kept so far stay, so the
  next start resumes. A 429 on notes or tasks stops it too, never a warning.
- Every contact gets "Do not contact" first (so it always has its own
  field): Yes (with "Do not contact channels", from `dnd` and `dndSettings`
  statuses `active`/`permanent`), No only when `dnd` is `false` and
  `dndSettings` is an object with every channel `inactive`, and Unknown for
  anything missing or unreadable. HighLevel's spec documents `dnd` and
  `dndSettings` on the get-contact response but not on the contacts list
  this reads; when the list omits them every contact reads Unknown.
- A private integration token is scoped to one location and does not say
  which; the location id is recorded at connect time
  (`pipedream_mcp`'s `ProviderAccounts`, `connected_app_provider_accounts`)
  and is the snapshot `account`. A grant without one reads as not connected.
- Reads run Composio's `highlevel_mcp` tools (`ConnectedAppProxy::execute_tool`,
  through `import_tracker`'s `Session::tool`), never the proxy: Composio's
  proxy refuses HighLevel's API host for this toolkit (400, code 2810
  `ExternalProxy_OriginMismatch`, base URL `www.gohighlevel.com`), and
  setting `base_url` on the connection does not change that. Mapping:
  custom fields `HIGHLEVEL_MCP_LOCATIONS_GET_CUSTOM_FIELDS`, pipelines
  `HIGHLEVEL_MCP_OPPORTUNITIES_GET_PIPELINES`, contacts
  `HIGHLEVEL_MCP_CONTACTS_GET_CONTACTS`, opportunities
  `HIGHLEVEL_MCP_OPPORTUNITIES_SEARCH_OPPORTUNITY`, tasks
  `HIGHLEVEL_MCP_CONTACTS_GET_ALL_TASKS`. The location is the connection's
  own, so no tool argument names it.
- The toolkit has no tool for users, businesses or contact notes. Those
  reads come back empty with a plan warning (`GhlTool::Unavailable`):
  owners are not matched to teammates, companies come from email domains,
  and notes do not come over.
- A tool answer's envelope is not documented (the toolkit's output schemas
  are empty), so `unwrap_answer` searches it (Composio `data`, MCP
  `content` text, `structuredContent`, JSON as text) for the object holding
  the read's list and hands that to the unchanged parsing. HighLevel errors
  inside the envelope keep their status; a 429 or rate-limit text there, or
  in a failed tool's error, stops the read like an HTTP 429.
- Tasks (when on) are one request per contact, read only
  for the first `MAX_ACTIVITY_CONTACTS` (5,000) contacts with a plan
  warning past that; a
  compile-time check keeps one read's worst case far under HighLevel's
  200,000 requests a day per location. At most 25 of each per contact are
  kept, as one Notes and one Tasks text field (2,000 characters each).
- Every contacts and opportunities page, and notes and tasks in batches of
  25 contacts, is kept in `import_crm_read_page` as it arrives
  (`import_crm::checkpoint`, `import::outbound::pg_crm_checkpoints`), so a
  read that stops resumes from its last page. Pages are keyed by user, app
  (`highlevel_mcp`) and location; starting a read claims the key, and a read
  that a newer one took over keeps no more pages, so two never mix. A whole
  read deletes its pages; a read with a page over a day old starts over; the
  harness's import sweeper deletes pages over a day old; disconnecting the
  app deletes them. The small listings (custom fields, pipelines) are read
  again each time.
- Composio's `highlevel` toolkit is OAuth with a client of our own;
  `highlevel_mcp` takes an API key, which is what this reads through.
- Opportunities carry no currency or close date; deals leave them empty.
- A custom field value is read from `value`, `fieldValue` (the spec's
  opportunity shape) or a typed key (`fieldValueString`,
  `fieldValueNumber`, `fieldValueArray`, `fieldValueDate`), the first that
  is not null.
- Opportunities are per person (businesses are not read), so their
  pipelines track contacts in Macro and each deal is its contact's entry.
