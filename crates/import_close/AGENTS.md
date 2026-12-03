# import_close

## What it is

Read-only Close snapshot for the one-click CRM import in `crates/import`:
users, leads (as companies, their custom fields as `Property` text) with
their embedded contacts, opportunity pipelines with statuses, and
opportunities.

## Start here

- `src/client.rs`: `CloseRead` (every request the import may make),
  `CloseConnections` (the `CrmConnections` adapter, app slug `close`).
- `fixtures/snapshot.json`: synthetic responses backing the tests.

## Boundaries

Reads only, through the user's connected-app grant. Writing belongs to
`import`; credentials to `pipedream_mcp`.

## Checks

- `cargo test -p import_close`

## Gotchas

- A lead's `url` is its website, used as the company domain.
- Opportunity values are in cents and are divided by 100.
- Leads carry no owner field, so companies and contacts have none.
- The snapshot `account` is the pipelines' `organization_id`; an
  organization with no pipeline fails the snapshot.
