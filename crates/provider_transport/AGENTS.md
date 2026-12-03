# provider_transport

## What it is

Mail and calendar: sends Gmail, Google Calendar and Microsoft Graph requests
under a `Credential`, either a bearer token or a Composio connected account
whose requests go through Composio's proxy. Design:
`docs/amalgament-composio-mail.md`.

## Start here

- `src/lib.rs`: `execute(&Credential, RequestBuilder)`, `install_composio`,
  `require_bearer`.
- `src/composio.rs`: `ComposioProxy::call` (the envelope call, also used by
  `pipedream_mcp`'s `ConnectedAppProxy`) and `ComposioProxy::execute` (rewrite
  a `reqwest::Request`, rebuild a `reqwest::Response`).
- `src/link_accounts.rs`: the read-only port over `email_link_composio_accounts`.
- `src/composio/tools.rs`: `ComposioProxy::list_tools` (input schemas) and
  `execute_tool`, counted like proxy calls; imports through a mapping use
  them with `ProxyPurpose::Import`.

## Scope

- Owns: the `Credential` type (`email_api_client`'s `AccessToken` re-exports
  it), the proxy rewrite, and counting calls in `composio_proxy_usage_daily`.
  A call's purpose is a fixed `ProxyPurpose` category, never a path: told
  from the path, or set by the caller (`ProxyCall::purpose`; connected-app
  imports pass `Import`).
- Not here: the connect flow and the `email_link_composio_accounts` migration,
  polling, or deciding which links are Composio links.

## Boundaries

- Depends on: nothing in the workspace.
- Used by: `gmail_client`, `calendar_events`, `email_api_client`,
  `pipedream_mcp`, the email and calendar token sources.

## Gotchas

- A provider's status, including 401 and 429, is the rebuilt response's
  status; only Composio's own refusals are `TransportError`s (account errors
  map to `AuthRequired`). A 400 with Composio code 2810
  (`ExternalProxy_OriginMismatch`: an endpoint off the toolkit's base
  domain) is a `Refused` error carrying Composio's bounded message, checked
  before the account fragments because that message can mention the
  connected account. Any other Composio 4xx except 408 and 429 is
  `Refused` too, naming only Composio's slug and code (the body can echo
  request content); `Refused` is not transient, so callers do not retry it.
  A Composio 5xx or 408 stays a transient `Proxy` error.
- The proxy carries JSON bodies only and never an `Authorization` header;
  bodies over `COMPOSIO_MAX_BODY_BYTES` (4 MiB) are refused before calling.
- Push watches have no Composio form: callers check `require_bearer` and skip.
- A process must install the proxy at startup (`install_composio_from_env`,
  feature `env`, reads `COMPOSIO_API_KEY_SECRET_NAME`) or Composio credentials
  fail with `NotConfigured`; bearer credentials need no install. Installed in
  `email_service` (server, `pubsub_workers`) and `calendar_service`.
- Token sources call `composio_credential(accounts, link_id, toolkit)` first:
  `gmail` for mail, `googlecalendar` for Google Calendar, `outlook` for Graph
  mail and calendar. An inactive row is a reauth error.
- Queries are runtime `sqlx::query` (behind the `postgres` feature) until the
  offline cache covers both tables.

## Checks

- `cargo test -p provider_transport --all-features` (mock Composio server; no
  database).
