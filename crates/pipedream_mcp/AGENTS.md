# pipedream_mcp

## What it is

Part of the AI agent tools feature. Lets users connect third-party apps
through a connections provider that owns grants/tokens/refresh: Pipedream
Connect by default, or Composio where `CONNECTIONS_PROVIDER=composio`. The AI
loop calls their tools through the provider's remote MCP. A user the
`macro-connect` flag is on for is on Macro Connect alone (Macro's own OAuth
apps; Connect owns grants and refresh): directory, connect flow, tool
listings, and calls all go through Connect, with no Pipedream fallback.

## Start here

- `src/lib.rs`: crate doc comment — explains why this is fully separate from
  the native `mcp_client` stack.
- `src/domain/ports.rs` + `src/domain/models.rs`: connection model and ports.
- `src/outbound/api.rs`: the Pipedream HTTP API client, including the
  Connect API proxy (`ConnectedAppProxy`) that calls an app's own REST API
  with the account's credentials; catalog entries preserve Pipedream category
  labels for clients to group without a local taxonomy. `HIDDEN_APP_SLUGS`
  are never offered.
- `src/outbound/composio.rs` (+ `composio/mcp.rs`, `composio/proxy.rs`): the
  Composio adapter for the same ports. Users are known to Composio by
  `composio_user_id` (a SHA-256 of the Macro user id, never the email);
  connected inboxes go through `ComposioMail` (`composio/mail.rs`), which
  holds their accounts under `composio_mail_user_id`, a different digest,
  so an inbox account is never an AI app connection; `/pipedream/mcp/complete`
  also refuses an account in `email_link_composio_accounts` (`MailAccounts`,
  409);
  connecting is a redirect to a Composio connect link through the toolkit's
  enabled auth config: a custom OAuth one (our own OAuth app, entered in
  Composio's dashboard) wins over a Composio-managed one, token configs are
  skipped, and a managed one is created when none exists (`link_auth_config`);
  only `ACTIVE` accounts count; MCP is a direct-tools tool router session per
  app, reused for 30 minutes so one MCP conversation keeps one URL. The
  proxy call itself is `provider_transport::ComposioProxy::call`, shared with
  mail and calendar. `ConnectedAppProxy::proxy` takes the call's
  `ProxyPurpose` (`None` tells it from the path); hosts that read connected
  apps count Composio calls with `ConnectionsClient::with_usage`
  (`PgUsageRecorder`, `composio_proxy_usage_daily`).
  `ConnectionsClient::counted_composio_proxy` hands imports a copy of that
  proxy that counts every call. `ConnectedAppProxy::execute_tool` runs one
  of the connection's own Composio tools (`provider_transport`'s
  `execute_tool`) for apps the proxy cannot reach (Composio refuses proxy
  endpoints off the toolkit's base domain); Pipedream and inbox clients
  refuse it (the trait's default).
- `src/outbound/provider.rs`: `ConnectionsProvider` (the `CONNECTIONS_PROVIDER`
  setting) and `ConnectionsClient`, the one client type composition roots
  build and every consumer is generic over.
  `ConnectionsClient` also implements `MacroConnect` as "not available"
  (`connect_only` false, no apps, operations refuse), so Macro Connect stays
  unwired wherever it is the router's type. Its rows are stored with
  `provider = pipedream` on Composio too: the column only tells the
  deployment's provider from Macro Connect.
- `src/outbound/pg_connection_repo.rs`: the `pipedream_mcp_connections` table,
  and the `mcp_overlays` table (`ConnectorOverlays`): catalog apps that connect
  through their own MCP server on the native stack instead of Pipedream.
  Connection reads skip overlaid slugs, and `complete_pipedream_connection`
  (also reached through `recover_pipedream_connection`)
  refuses them (409) and deletes the new Pipedream account. Completing an
  account for an app the user already connected deletes the account it
  replaces (best effort, like disconnecting).
- `src/domain/service/token_connect.rs` + `composio/token.rs`:
  `POST /pipedream/mcp/token-connect`, for apps whose auth is a pasted API key
  or token. The token goes to Composio as a connected account under a custom
  (`use_custom_auth`) auth config of the toolkit's `API_KEY` or
  `BEARER_TOKEN` scheme, filling the toolkit's one secret connection field; a
  toolkit needing more fields is refused with their names. The account is
  then completed like any connect flow. `ProviderToken` redacts itself and refuses more than 8 KiB; the
  token is never stored or logged here. An optional `provider_account` (a
  HighLevel location id) is kept in `connected_app_provider_accounts`
  (`ProviderAccounts`), saved in one transaction with the connection. A new
  account that cannot be recorded is deleted, and so is the account a
  reconnect replaces. Pipedream deployments answer 400.
- `src/inbound/toolset.rs`: how connected apps surface as agent tools.
- `src/inbound/connections_toolset.rs` + `src/domain/service/intents.rs`:
  `ListConnections`, `StartConnection` and `DisconnectConnection`, on every
  host (chat, agent sessions, the channel bot, MCP). A tool never connects
  an app or takes a credential: `StartConnection` records a
  `connection_intents` row and answers a link to `/app/connect/<id>`, where
  the person, in their own session, sees the app and its purpose (and may
  change it) before the provider's flow starts; `/pipedream/mcp/complete`
  then records the confirmed purpose (`intent` in its body). The page's
  routes, `GET /pipedream/mcp/intents/{id}` and `POST .../confirm`, refuse
  anything but a person's own session (no agent, API or MCP token, or code
  run). `DisconnectConnection` takes two calls, the second naming the
  first's code; that guards against accidents, not consent (in chat the
  model sees the code). Each connection's `purpose` is `keep` or
  `one_time_import`; intents are per person, single use, short-lived and
  limited to 20 an hour. A connect dialog may also send the person's chosen
  `purpose` to `/complete` or `/token-connect`; it is recorded only for a
  person in their own session (`record_chosen_purpose`), and an intent's
  confirmed purpose wins.
- One-time connections end after their import: the import crate's sweeper
  lists them (`ConnectionIntents::one_time_connections`) and, once the
  app's import finished cleanly and a day passed, deletes the row only while
  it is unchanged since listed (`delete_one_time`, same account, same
  `updated_at`), records it in `one_time_disconnects`, then deletes the
  provider account (`domain/service/one_time.rs`, through
  `ai_tools::import_one_time`). A provider deletion that fails stays queued
  (`provider_deleted_at` unset) and every sweep retries it until the
  provider confirms; after `ALERT_AFTER_ATTEMPTS` (5) failures an
  error-level `one_time.provider_delete_stuck` event is logged once
  (`alerted_at`), and retrying continues.
  `GET /pipedream/mcp/connections/disconnected-after-import` and
  `ListConnections` show those apps (90 days, until reconnected) as
  "Disconnected after import", with how to revoke the grant in the app
  itself.
- Shared connections (`SECURITY.md` is the trust model):
  `domain/service/sharing.rs` holds every rule; `authorize_connection_use`
  is the one per-call decision ("may principal P use connection C for action
  A"), for direct AI use now and app/worker manifests later.
  `shared_with` is the choice made for a person (one share per app, none for
  an app they connected); `usable_connections` (`ShareGate::usable`) lists
  every account for hosts that let them choose (public MCP's `account`), and
  a chosen share of an app they also connected passes the gate. Grants live in
  `connection_shares` (team or member, `read_only`/`read_write`/`routine_drafts`, cascading
  with the connection), uses in `connection_share_uses` (no arguments or
  results), both through `ConnectionShares` (`pg_connection_repo/sharing.rs`).
  `ShareGate` (`ConnectionSharing`) is what `mcp_select::McpToolSelector::
  with_sharing` loads: `PipedreamToolSet::with_shared` opens the owner's
  sessions and passes every call to a shared app through the gate, then
  records it. A view-only share runs only actions `ActionMetadata` marks
  read-only (Composio tool tags, `composio/actions.rs`; Pipedream: none).
  Support (a seat row, or the platform's answer through `SupportRoles`,
  failing closed) neither shares nor receives; shares are held to
  `sharing::limits` (per share per minute, per connection per minute and
  per day); a write share's call is recorded `pending` before it
  is sent; the host prunes uses older than 30 days (`prune_share_uses`).
  A `routine_drafts` grant (`sharing::drafts`, `authorize_routine_draft`)
  lets team routines create drafts, never send, in the member's mailbox
  through `POST /pipedream/mcp/routine-drafts` (`routine_drafts_router`,
  routine-run credentials only); it never reaches a person's AI.
  Routes: `/pipedream/mcp/connections/shares` (list; share and
  `DELETE .../{id}` only in a person's own session),
  `/connections/share-uses`, `/shared-with-me`, `/shared-with-me/uses`
  (`inbound/axum_router/sharing.rs`).
- `src/outbound/connect.rs`: the Macro Connect adapter over
  `connect_client` (a pinned copy of Connect's client): tools through Connect's
  MCP gateway, app API calls with an exported access token, catalog apps
  addressed by the Pipedream slugs they replace, or by their Connect id when
  Pipedream has no such app.
- `src/outbound/dispatch.rs`: `ConnectorBackends`, the one type hosts wire:
  it holds the host's `ConnectRollout` (the `macro-connect` PostHog flag,
  read by `ai_tools::macro_connect_rollout`). A user on Connect alone gets
  Connect's directory and tool listings, and their Pipedream rows are
  refused; everyone else stays on Pipedream. A Connect row always reaches
  Connect.
- `src/domain/service/connect.rs`: `start_connect_session` and
  `complete_connect_connection` record Connect connections; the router only
  calls them for users on Connect alone (`MacroConnect::connect_only`).

- `ListConnections` also shows custom MCP server shares (what the person
  shares, what is shared with them) through the `CustomServerShares` port,
  which `mcp_client` implements; the rules and rows are that crate's.

## Scope

- Owns: Pipedream connect-flow state, the `pipedream_mcp_connections` table,
  the `mcp_overlays` table, `connection_shares` and `connection_share_uses`,
  and loading a user's Pipedream tools into the agent toolset.
- Not here: deciding whether a user's tools come from Pipedream or the native
  MCP stack → `mcp_select`.

## Boundaries

- Depends on: `ai_toolset`, `mcp_toolset`, `macro_authorization`,
  `macro_user_id`, `provider_transport`, `connect_client` (the only Connect
  crate Macro may use).
- Used by: `ai_tools`, `import_notion`, `import_tracker`, `import_linear`,
  `import_jira`, `agent_egress`, `agent_harness`,
  `granola_sync`, `mcp_select`, `services/agent_harness_service`.

## Gotchas

- `POST /pipedream/mcp/token` answers a `flow`-tagged body: `hosted_ui`
  (Pipedream's Connect token), `redirect` (Composio's `redirect_url` and
  pending `account_id`, which `/complete` answers 404 for until it is active)
  or `connect` (Macro Connect's `connect_url`). `hosted_ui` and `connect`
  also carry `provider`. Redirect providers need `app_slug` in the request
  body.
- Composio's toolkit slugs differ from Macro's app slugs for some apps
  (`google_drive` is `googledrive`, `slack_v2` is `slack`):
  `composio.rs`'s `TOOLKIT_ALIASES` maps every slug the adapter receives
  (`toolkit_slug`) and reports accounts and catalog entries under Macro's
  slug (`macro_slug`), so rows are stored under the slugs their readers use.
  Listing accepts either name and answers with the one asked for. Mapped
  imports call Composio themselves and send `toolkit_slug` too. Granola is
  the exception: Composio's Granola is its MCP server (`granola_mcp`, DCR
  OAuth), stored under that slug so Granola meeting sync, which reads
  Granola's API through a Pipedream `granola` account, never takes it for
  its own. Toolkits that connect by DCR OAuth (many `*_mcp` ones) are
  offered and connect through a `use_custom_auth` `DCR_OAUTH` auth config,
  created on first connect when Composio refuses a managed one.
- A `provider = connect` row stores Connect's app id in `account_id` and keeps
  the Pipedream slug in `app_slug`, so `mcp_select` and agent egress need no
  changes. Granola connects through Connect like any app (an MCP grant).
  Granola meeting sync still reads Granola's API-key REST API, so it only
  syncs Pipedream-held Granola accounts; sync over Granola's MCP server is
  follow-up work.
- The Connect consent redirect (`/pipedream/mcp/connect/callback`) is public
  and records nothing; the app polls `/pipedream/mcp/connect/complete`, which
  trusts only Connect's own connection list.
- Completing a connection (Pipedream, its recovery, or Connect) turns the app
  on, even over a row the user disabled: the app reads a disabled result as a
  failed connect, and agent discovery reports a disabled app as unconnected.
- A Macro Connect grant outranks an overlay: the store returns it, and
  status checks read it before the overlay's native connection.
- Overlaying an app hides its Pipedream grant from every reader, including
  imports (Linear, Jira, Notion) and Granola sync, which use the Pipedream
  proxy. Keep those slugs out of `mcp_overlays` until their readers have a
  native path.
- Discovery answers an overlaid app's connection status through
  `OverlayConnections` (implemented in `mcp_select` over the native store); its
  advertised tools still come from Pipedream's listing for the slug.
- `github` is overlaid, but its native server is authorized by the GitHub
  account link (`mcp_client`'s `WithLinkedGithub`), not MCP OAuth; the
  frontend connects it by linking the account.

## Checks

- `cargo test -p pipedream_mcp` (`SQLX_OFFLINE` unset; requires local MacroDB).

## Related

- Rules: `.agents/rules/rust/architecture.md`
