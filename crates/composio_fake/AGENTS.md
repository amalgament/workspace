# composio_fake

## What it is

Test support for CRM imports: a fake Composio API (axum, on a local port)
that the real `pipedream_mcp` `ComposioClient` and `provider_transport`
`ComposioProxy` talk to, serving a synthetic GoHighLevel location (through
`highlevel_mcp` tools) and HubSpot portal (through the proxy). No real
account, token or network.

## Start here

- `src/lib.rs`: `FakeComposio` (start, request log, `unexpected`, accounts,
  `authorize` for the OAuth link flow, `set_base_url`) and the Composio rules
  it enforces: `x-api-key`, token connect fields (`highlevel_mcp` needs
  `location_id` besides the key; `rejected-token` is refused 400), active
  account and user checks, and the proxy's 400
  `ExternalProxy_OriginMismatch` (code 2810) for an endpoint off the
  toolkit's registrable domain.
- `src/ghl.rs`: HighLevel records in API v2 shapes, paging by
  `startAfterId`, `Envelope` (every tool answer wrapping our reader should
  accept), `OpportunityValues` (documented `fieldValue` or typed
  `fieldValue*` keys), `Fault` (429 in a failed tool or inside the answer,
  a tool error, or a Composio HTTP status on a chosen page).
- `src/hubspot.rs`: HubSpot CRM v3 reads.
- `fixtures/gohighlevel.json`, `fixtures/hubspot.json`: the shared synthetic
  fixtures, each record annotated with its expected import outcome. Copied
  from the import-tests fixtures (`generate.py --check` there); refresh both
  copies together.

## Boundaries

- Used by: `crates/import` tests (`one_click/test/crm/composio.rs`).

## Checks

- `cargo test -p composio_fake`
- The whole suite on a throwaway Postgres: `just import_e2e`
  (`tooling/scripts/import-e2e.sh`; `--include-ignored` adds the known gaps).

## Gotchas

- The registrable domain is a host's last two labels, not a public-suffix
  list; right for every host served here.
- Tool answer envelopes and checkbox values (`["Yes"]`) are plausible
  shapes, not verified against a live account; the spec-documented shapes
  are the defaults.
