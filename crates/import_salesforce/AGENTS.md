# import_salesforce

## What it is

Read-only Salesforce snapshot for the one-click CRM import in
`crates/import`: active users, accounts (as companies), contacts,
opportunity stages, opportunities and their contact roles. Opportunities
land in one "Opportunities" pipeline with the org's active stages.

## Start here

- `src/client.rs`: `SalesforceQuery` (every SOQL query the import may run),
  `SalesforceConnections` (the `CrmConnections` adapter, app slug
  `salesforce`).
- `fixtures/snapshot.json`: synthetic responses backing the tests.

## Boundaries

Reads only, through the user's connected-app grant. Writing belongs to
`import`; credentials to `pipedream_mcp`.

## Checks

- `cargo test -p import_salesforce`

## Gotchas

- Requests use paths relative to the org's instance
  (`/services/data/v60.0/query`); the connected-app proxy must resolve the
  instance host from the connection. `nextRecordsUrl` is followed only when
  it is a query continuation on the same version.
- Custom fields are not read: SOQL `FIELDS(CUSTOM)` caps a query at 200
  rows, and reading them needs a describe per object. Industry, Type and
  contact Title are kept as properties.
- The snapshot `account` is the org id (`SELECT Id FROM Organization`, the
  first query), required.
- Multi-currency orgs' `CurrencyIsoCode` is not queried (it fails on
  single-currency orgs), so deals carry no currency.
