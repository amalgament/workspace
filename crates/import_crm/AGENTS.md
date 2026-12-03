# import_crm

## What it is

Shared read-only CRM contracts: the source-neutral `Snapshot` (the
provider `account` every reader must read from the API, owners,
companies, contacts, pipelines with stages, deals, custom fields as
`Property` text) and the object-safe `CrmConnections` read port. Used by the
one-click CRM import in `crates/import`; one provider crate per CRM
(`import_hubspot`, `import_pipedrive`, `import_attio`, `import_salesforce`,
`import_close`, `import_ghl`) implements the port.

## Start here

- `src/model.rs`: the snapshot and `CrmError` (a transport error's text
  keeps every cause, Composio's reason included, and no source paths).
- `src/outbound.rs`: `Reader` (fixed GET/POST, or a fixed Composio tool
  through `Reader::tool`, over `import_tracker`'s paced, 429-aware
  transport, undecodable records kept as warnings) and
  `Cursors` (a repeated cursor fails instead of looping).
- `src/read.rs`: provider JSON to ids, text and numbers.
- `src/checkpoint.rs`: `ReadCheckpoints`, pages a reader keeps as they
  arrive so a stopped read resumes, fenced by the `ReadId` of the read that
  started last (GoHighLevel uses it; Postgres implementation in `import`,
  swept by the import sweeper and dropped when the app is disconnected).

## Boundaries

Provider adapters read only. Planning, writing to the Macro CRM and the
ledger belong to `import`; credentials belong to `pipedream_mcp` (the
Composio or Pipedream proxy).

## Recipes

- Add a CRM: new `crates/import_<provider>` (copy `import_pipedrive`: a
  closed read enum with fixed URLs, `Connections::new(store, proxy, "<slug>",
  interval)`, fixtures under `fixtures/`) → workspace `Cargo.toml` →
  `ImportSource` in `crates/import` → register it in both hosts'
  `with_crm_connections` → migration widening the source checks → web
  `isWorkspaceSource` and catalog.

## Checks

- `cargo test -p import_crm`

## Gotchas

Never accept arbitrary paths or queries from callers. Keep pagination
complete and fail on a repeated cursor rather than truncating, up to
`MAX_RECORDS_PER_OBJECT` (200,000) records per object type: a listing past
it stops with a plan warning (`Reader::reached_cap`).
