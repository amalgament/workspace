# treg_client

## What it is

Part of the Prospecting app: the HTTP client for treg (<https://treg.to>), the
data-tool gateway research calls go through. It calls an endpoint with the
platform key and reports what treg says the call cost.

## Start here

- `src/client.rs`: `TregClient::call`, `Charge` and `TregError`.

## Scope

- Owns: the wire protocol: `POST|GET /call/<endpoint>` with `X-Treg-Token`,
  `X-Treg-Route-Max-Cost` for routed `treg.*` endpoints, and reading
  `X-Treg-Cost-Micro`, `X-Treg-Async` and `X-Treg-Call-Id`.
- Not here: which endpoints may be called, ceilings and who pays →
  `crates/prospecting`; holds and settlement → `crates/ai_billing`.

## Boundaries

- Depends on: `macro_env_var` (`TREG_API_KEY`).
- Used by: `prospecting` (`outbound/treg_gateway.rs`), `ai_tools`.

## Checks

- `cargo test -p treg_client`

## Gotchas

- `TREG_API_KEY` is optional: without it every call is `NotConfigured` and no
  host lists the prospecting tools. Never log or return the key.
- A refusal can still be charged (some endpoints bill every call):
  `TregError::Refused` carries the reported charge.
- `TregError::Unavailable { sent }` is false only when the connection was
  never made. Anything else may have run at treg and must not be treated as
  free.
