# import_hubspot

## What it is

Read-only HubSpot CRM snapshot for the one-click CRM import in
`crates/import`: owners, companies, contacts (with their companies), deal
pipelines with stages, and deals (with companies and contacts). Custom
(non-HubSpot-defined, visible) properties are read as `Property` text.

## Start here

- `src/client.rs`: `HubSpotRead` (every request the import may make),
  `HubSpotConnections` (the `CrmConnections` adapter, app slug `hubspot`).
- `fixtures/snapshot.json`: synthetic responses backing the tests.

## Boundaries

Reads only, through the user's connected-app grant. Writing belongs to
`import`; credentials to `pipedream_mcp`.

## Checks

- `cargo test -p import_hubspot`

## Gotchas

- Object lists request only the standard properties the import maps plus
  at most 100 custom ones, so the URL stays within HubSpot's limit; the
  rest are reported as a warning.
- The snapshot `account` is the portal id from `account-info`, required:
  it scopes every import key, so an unreadable account fails the snapshot.
- Association lists inside object pages are not paged further; a record
  with more than HubSpot's inline page of associations keeps only those.
