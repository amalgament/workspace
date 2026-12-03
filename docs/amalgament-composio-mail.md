# Mail and calendar through Composio

Owner decisions (2026-11-06):

- Gmail, Google Calendar, Outlook mail and Outlook calendar connect through
  Composio connected accounts (Composio-managed auth). No own Google or
  Microsoft OAuth app.
- Superseded for Outlook (owner decision, 2026-11-10): Outlook mail and calendar move
  to our own Entra app ("Amalgament"), entered in Composio's dashboard as a
  custom OAuth auth config. Own-app calls count against the 100K general
  pool, not the 20K managed pool or the per-app managed rates
  (https://composio.dev/pricing/platform). The link flow prefers an enabled
  custom OAuth config over a managed one (`link_auth_config`), so creating
  the config switches new connections and disabling it switches them back.
  Existing accounts stay on the managed app and keep working; moving one
  means deleting it and reconnecting
  (https://docs.composio.dev/docs/authentication/white-labeling-authentication.md).
- Composio never exposes raw access tokens. Every provider call goes through
  Composio's proxy (`crates/pipedream_mcp/src/outbound/composio/proxy.rs`).
  The proxy body is a JSON object only; binary answers come back as
  `binary_data { url, contentType, size, expiresAt }`; the endpoint must stay
  on the provider's domain; headers and query go in `parameters`.
- Every proxied call has a provider cost.
  No push watches. Poll on a per-link interval, a "Refresh now" button for
  one sync on demand. The interval is a setting, never a constant.

Owner decision (2026-11-10): an organization that has never bought
credits syncs once a day plus "Refresh now"; one that has bought credits
syncs hourly. The inbox settings row says which ("Syncs once a day. Use
Refresh now to sync sooner. Workspaces with credits sync hourly." or
"Syncs hourly.").

## Design

1. **Credential.** `AccessToken`
   (`crates/email_api_client/src/domain/models/auth.rs`) becomes
   `Bearer(secret)` or `Composio { connected_account_id, composio_user_id }`.
   Token sources return the Composio variant for Composio links.
2. **Transport.** New crate `provider_transport`:
   `execute(&Credential, reqwest::Request) -> reqwest::Response`. Bearer adds
   the token as today; Composio rewrites the request into a proxy call and
   rebuilds a `reqwest::Response` (`From<http::Response<_>>`). Binary answers
   are fetched from the `binary_data` URL. Every Composio call is counted in
   `composio_proxy_usage_daily(day, link_id, toolkit, purpose, calls, errors)`.
3. **Call sites.** Gmail client (26 `bearer_auth` sites), Google Calendar
   (`calendar_events/src/outbound/google.rs`, 13 sites) and the Outlook choke
   point (`email_api_client/src/outbound/outlook/transport.rs`). Composio
   links skip the 401 refresh-and-replay and map 401 to `AuthRequired`.
   Graph `$value` downloads use `attachments/{id}` with `contentBytes`;
   Graph upload-session PUTs go direct (pre-authorized URL). Gmail send is
   JSON `{raw}`; sends over the proxy size limit are refused with a clear
   error.
4. **Connection.** Table `email_link_composio_accounts (link_id, toolkit,
   connected_account_id unique, composio_user_id, status, created_at)`, key
   `(link_id, toolkit)`. Completing a Composio connect reads the address via
   the proxy (`getProfile` or `/me`), inserts `email_links`, the side row and
   `calendar_accounts`, then runs the existing init path. Disconnect runs the
   existing teardown without watch calls, then deletes the Composio account.
5. **Schedule.** Table `email_link_sync_policy (link_id, interval_seconds,
   next_poll_at, consecutive_failures, paused_reason, last_manual_at)`;
   null interval means the default, 3600 (hourly); 86400 (daily) while the
   owner's organization has never bought credits. `composio_mail::cadence`
   decides it per owner through the authentication service's import check
   (`POST /internal/amalgament/imports/check`): for a new link on the next
   pass, then hourly, until a purchase is seen (`purchase_seen_at`, never
   asked again). Outside the platform (`NotLinked`) is daily on a deployment
   with `ENABLE_AI_USAGE_ENFORCEMENT=every_feature`, hourly elsewhere; no
   answer keeps the interval. Moving to hourly brings each loop's next run to
   within an hour. A daily link gets 3 "Refresh now" uses per UTC day; past
   that it answers 429 "This inbox has used today's manual syncs. Workspaces
   with credits sync hourly." Refreshing never asks the platform more often
   than hourly. The existing due-work loops re-arm
   Composio links by the policy interval; Gmail gets a poll loop
   (`GmailPoll`: one `history.list` when nothing changed). `POST
   /email/links/{id}/refresh` (once per 60 s; 3 per UTC day on the daily
   cadence). Backoff: 429 honors
   retry-after, other failures double up to 24 h, inactive account or 401
   pauses with `needs_reauth`. Watches and health probes skip Composio links.
   Initial backfill for Composio links is capped at 30 days.
   Built in `services/email_service/src/composio_mail/` (see its
   `AGENTS.md`). Gmail connects mail first, then Google Calendar for the same
   link in the same consent tab; the calendar account's primary calendar
   must be the inbox's address, or completing refuses it (409) and deletes
   the new account. Outlook's toolkit covers both. A link is a
   Composio link when it has `email_link_composio_accounts` rows, and the sync
   loops read "has an `email_link_sync_policy` row" as "polls, no push".
   The 30-day cap (`COMPOSIO_BACKFILL_WINDOW_DAYS` in `email_api_client`):
   a Gmail backfill job of a Composio link lists only threads with a message
   after the job's `created_at` minus 30 days (`list_threads` with
   `received_after`, Gmail `after:`), the priority pass included, and its
   total is counted by paging that same listing instead of the profile's
   `threadsTotal` (one extra `threads.list` page per 500 threads). An
   Outlook folder's first delta walk adds
   `$filter=receivedDateTime ge <now - 30 d>`; Graph keeps the filter in its
   next and delta links, so later syncs never reach older mail, and changes
   to older messages are not tracked. Any later backfill job of a Composio
   link is capped the same way.
6. **Bodies.** Gmail stays eager (`format=full`, one call per message).
   Outlook delta selects metadata fields; bodies load when opened
   (`body_state`, `POST /email/messages/{id}/body`). Later step.

## Built and verified (2026-11-06)

- `provider_transport` (credential, proxy, usage counter,
  `composio_proxy_usage_daily`), all Gmail, Google Calendar and Graph call
  sites on a `Credential`, the `pipedream_mcp` proxy (and the import readers
  behind it) on the shared `ComposioProxy::call`.
- Credentials have one source: `provider_transport::composio_credential`
  over `PgComposioLinkAccounts` (status `active` yields the credential,
  any other status `Inactive`, which token sources map to reauth). The connect
  flow (`composio_mail::store`) owns and writes both tables; its migration
  `20261106174842` is the only one creating them. `status` is `active` or
  `needs_reauth` (check constraint). Code that holds a
  credential tests `Credential::is_composio`; code that only has a link id
  (link_manager, poll claims) reads the table.
- One Gmail cursor read: `MailboxSyncClient::current_cursor` (profile
  `historyId`), also used by the Composio stand-in subscription.
- `COMPOSIO_API_KEY_SECRET_NAME` reaches `email_service`,
  `email_pubsub_workers` and `calendar_service` from the shared map in
  `infra/amalgament/env/generate.py` (same `composio-api-key` secret as the
  agent harness; the env scan finds the var in each service's code).
- Verified only against wiremock and a scratch database; no call has reached
  Composio.

## Unverified

- Outlook scopes. `composio_mail::connect::OUTLOOK_SCOPES` (Calendars.ReadWrite,
  Contacts.Read, Mail.ReadWrite, Mail.Send, MailboxSettings.ReadWrite,
  User.Read) is recorded in `email_link_microsoft_scopes` as if granted. The
  auth config is created as `use_composio_managed_auth` with no scopes
  (`pipedream_mcp/src/outbound/composio.rs`, `auth_config_id`), and a
  Composio-managed config cannot be told which scopes to request; the
  scopes Composio's managed Outlook app actually requests have not been
  checked. If they lack one (for example `Mail.Send` or
  `MailboxSettings.ReadWrite`), the matching calls fail with 403 at runtime.
  With our own Entra app the scopes are ours to set: the custom config
  should request exactly `OUTLOOK_SCOPES` plus `offline_access`.
  Same question for the Gmail and Google Calendar managed apps.
- Graph `$filter=receivedDateTime ge` on `mailFolders/{id}/messages/delta`
  through the proxy (documented by Microsoft; the test checks only that the
  parameter is sent).
- Proxy body size limit for Gmail sends, Composio's binary answers, the
  real per-call prices, and Composio rate limits.

