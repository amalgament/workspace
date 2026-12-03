# import_attio

## What it is

Read-only Attio snapshot for the one-click CRM import in `crates/import`:
workspace members, companies, people and deals. Non-system attributes are
read as `Property` text. Deals land in one "Deals" pipeline whose stages
are the deal `stage` attribute's unarchived statuses.

## Start here

- `src/client.rs`: `AttioRead` (every request the import may make),
  `AttioConnections` (the `CrmConnections` adapter, app slug `attio`).
- `fixtures/snapshot.json`: synthetic responses backing the tests.

## Boundaries

Reads only, through the user's connected-app grant. Record lists use
Attio's read-only `records/query` POST with only `limit` and `offset`.
Writing belongs to `import`; credentials to `pipedream_mcp`.

## Checks

- `cargo test -p import_attio`

## Gotchas

- A workspace without the deals object (404 or 403 on the stage statuses)
  imports its companies and people with a warning.
- Companies have no owner attribute by default, so none is read.
- The snapshot `account` is the `workspace_id` in the first member's id;
  a workspace without members fails the snapshot.
