# import_pipedrive

## What it is

Read-only Pipedrive snapshot for the one-click CRM import in
`crates/import`: users, organizations, persons, pipelines with stages, and
deals (every status but deleted). Custom fields (`edit_flag`) are read as
`Property` text, option ids turned into their labels.

## Start here

- `src/client.rs`: `PipedriveRead` (every request the import may make),
  `PipedriveConnections` (the `CrmConnections` adapter, app slug
  `pipedrive`).
- `fixtures/snapshot.json`: synthetic responses backing the tests.

## Boundaries

Reads only, through the user's connected-app grant. Writing belongs to
`import`; credentials to `pipedream_mcp`.

## Checks

- `cargo test -p import_pipedrive`

## Gotchas

- Organizations have no domain field; a custom field named Website (or
  Domain, Web, URL) is used, and `import` falls back to its persons' email
  domain.
- Reads go to `api.pipedrive.com/v1`; record links use the company domain
  from `/users/me`, and the snapshot `account` is its `company_id`
  (required).
