# import_tracker

## What it is

Shared read-only issue tracker contracts and Pipedream transport. Used by the reviewed workspace importer in `crates/import`.

## Start here

- `src/domain/`: source-neutral typed inventory and ports;
  `domain/normalize.rs` holds the task-tool helpers (status categories from
  free-text names, string-or-integer ids, cursors, GraphQL errors, dates).
- `src/outbound/`: fixed reads, pagination and rate-limit handling.

## Boundaries

Provider adapters read only. Planning, authorization, approval and writes to
Macro belong to `import`; credentials belong to `pipedream_mcp`.

## Checks

- `cargo test -p import_tracker`

## Gotchas

`Connections::with_header` adds a fixed header (an API version) to every
request a provider's sessions send. `Session::read` and `Session::tool`
retry a failed proxy or tool call (up to five attempts) only when the
failure may pass: a `provider_transport::TransportError` that is not
transient (Composio's `Refused`, such as an endpoint off the toolkit's
domain, or `AuthRequired`) ends the read at the first attempt, so it is
counted against import limits once. Every read is counted as
`ProxyPurpose::Import` in Composio proxy usage. `Session::tool` runs one of
the app's own Composio tools instead of a proxied request (for apps whose
API host the proxy refuses), paced on the same account budget; a failed
tool whose error says it was rate limited counts as a 429, and any other
failed tool is `Upstream` 502 with its bounded message.

Never accept arbitrary GraphQL or request paths from callers. Inventory never
writes to the connected provider. Keep pagination complete and reject cursors
that repeat instead of silently truncating a workspace.
