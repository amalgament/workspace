# import_monday

## What it is

Read-only monday.com inventory for one-click task imports. Maps the provider's
groups and tasks into the `import_tracker` snapshot that the tracker importer
in `crates/import` writes as initiatives and tasks.

## Start here

- `src/outbound/client.rs`: the closed set of reads, pagination and mapping.
- `src/outbound/client/test.rs`: synthetic fixtures shaped like the
  provider's documented responses.

## Boundaries

Reads only, through the user's connected account and the shared pacer in
`import_tracker::outbound::pipedream`. Planning, approval and writes belong to
`import`; credentials belong to `pipedream_mcp`.

## Checks

- `cargo test -p import_monday`

## Gotchas

Never accept arbitrary paths, queries or request bodies from callers.
Inventory never writes to the provider. Pagination is complete and a repeated
cursor fails the read instead of truncating the workspace.
