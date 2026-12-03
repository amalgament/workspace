# custom_connections

## What it is

Part of built things: a team's stored login to an outside REST API the
workspace has no built-in app for, and the one call path that uses it,
`worker.fetch` from a worker run. Customers never see env vars or keys in
code: an owner or admin types the login once on a workspace page.

## How it works

- A connection is `custom_connections` row: exactly one https API hostname
  (`HOSTS_PER_CONNECTION`, a schema CHECK too), and for OAuth an optional
  separate `token_host` (the token URL's host when it is not the API host,
  as ADFS, Okta, Azure AD and Salesforce sign in elsewhere; the CHECK
  `custom_connections_one_api_host` holds the token URL to one of the two),
  a login
  kind (`bearer`, `header`, `basic`, `oauth_password`,
  `oauth_client_credentials`), plain settings (header name, token URL,
  scope), what it may do (`read_paths`: GET/HEAD path templates;
  `operations`: declared writes, each method, path template, plain
  description and `reaches_people`; both proposed by the AI and used only
  once an owner or admin confirms them, `access_confirmed`), and the login sealed
  (`SecretSealer`: in production a KMS envelope, `KmsEnvelopeSealer`, with
  a data key per seal bound to team and connection; `AesGcmSealer` is for
  tests and local runs).
- `ConnectionServiceImpl`: create, list, get, replace login, delete, for the
  team's owners and admins only, at most `MAX_TEAM_CONNECTIONS` (25) a team.
  With `with_members_creating(true)` (`CUSTOM_CONNECTIONS_FOR_ALL`, owner
  decision 2026-11-28) any member creates one and lists or gets the team's;
  its creator (`created_by`) or an owner/admin replaces its login, tests it,
  changes its token URL and deletes it; `confirm_access` stays owners and
  admins only, and is what makes a connection usable by anyone on the team.
  A service built without `with_members_creating` follows the process
  switch (`allow_members_creating`, set by the harness with
  `CUSTOM_CONNECTIONS_FOR_ALL`), so the AI's `CreateCustomConnection` and
  the team settings tool agree with the routes. Owners and admins can stop
  members per team (`custom_connection_team_settings`, no row = members may;
  `GET/PUT /custom-connections/settings`, 404 with the switch off, kept out
  of OpenAPI; `UpdateTeamSettings` can only stop it). The team limit and the
  member check run with the insert under a per-team advisory lock
  (`insert_within`), as does changing the setting.
  Nothing it answers holds a secret. `CreateCustomConnection` is offered
  only in a process that serves workers (`ai_tools::mark_custom_connections_wired`).
- A matched change is the most specific template (most literal segments);
  a call any declared change that reaches people would match is refused.
- `Secrets` and `OutboundRequest` overwrite their values when dropped, and a
  cached OAuth token is held in `Zeroizing`.
- `FetchServiceImpl` (`ConnectionFetch`): `prepare` checks the connection is
  the team's, has a login and confirmed access, matches the call against
  what it declares (`access::match_call`: a GET/HEAD to a read path, or
  exactly one operation's method and template; a template placeholder takes
  one non-empty segment; no `.`/`..`/empty segments or encoded slashes), and
  refuses a read with a body, any query key naming a person or an action
  (`access::check_query`), a write body naming a person at any depth, and an
  operation that reaches people; then the URL (`hosts::build_url`: a
  path, never a URL, on an allowed host) and the headers (an allow list,
  `fetch::ALLOWED_HEADERS`, plus `content-type` on a change; everything
  else is dropped, so no method or URL override reaches the API), with no
  network. A change's body is JSON, or form fields under
  `application/x-www-form-urlencoded`; free text is refused, since who it
  reaches cannot be read;
  `send` opens the login, adds it (OAuth tokens cached per connection and
  login version until a minute before expiry; a 401 drops the token), and
  sends through `HttpTransport`.
- The token host is used only for the token request: `hosts::build_url`
  never sees it, so `worker.fetch` cannot call it by `host` or path. The
  token request is built in `fetch::oauth_token` alone (only `accept` and
  the grant's form fields, no caller header, query or body), goes only to a
  token URL whose host matches the stored `token_host`, takes a call slot
  like any call, and what it answers never leaves that function (a
  failure is `AuthFailed`, or `SignInRefused` when the answer is an OAuth
  error object: only its `error` class, mapped to `SignInReason`, and an
  ADFS/Entra code the description starts with (`^(MSIS|AADSTS)\d+`) are
  kept, logged on the warn and shown by Test and the connect page; never
  the description's text, the body or any field value). `hosts::check_token_url` holds it to the API
  host's rules after URL normalization (case, trailing dot, IDNA) plus the
  messaging deny list, and refuses a login, any port other than 443, any
  query or fragment.
- The connect page shows both hosts. `confirm_access` takes the `tokenHost`
  the page showed, and `replace_secrets` (`PUT /{id}/secrets`) a required
  `signInHost` (the token host, else the API host); each refuses a mismatch
  or a missing host, and each update is conditional on the stored token
  host, so a login is only ever typed for the host the person read. A test
  (`prepare_test`), like any call, needs confirmed access; `change_token_url`
  (`PUT /{id}/sign-in`) re-checks a new token URL, and a new token host
  un-confirms the connection, clears its sealed login and bumps
  `secret_version` (in the statement, and by a schema trigger for any other
  writer): a stored password or client secret is never sent to a host it
  was not typed for.
- `send` withholds an answer whole when it carries a login value the call
  carried (`echo::LoginWatch`; `FetchError::LoginEchoed`, a fixed message,
  never part of the answer), for every caller: `worker.fetch`, Test and the
  AI. Hiding inside an answer can never be complete, so it refuses instead.
  Looked for: the token, header value, client secret, signing secret, any
  password but a placeholder under 4 bytes, the username only when it is an
  API key sent with no password or such a placeholder, `user:password` and each
  login header with its scheme (whole only), and the credential after the
  scheme; never the client id or a username that names a person. Each is
  looked for raw, as hex, as base64 and base64url at every alignment, and as
  every third of it, in the content type and the body, read raw and after
  up to two steps of percent-decoding, JSON-like text scanned in the order
  written (keys and strings, and the values run together, so a split value
  reads whole whatever the key order; NDJSON and cut-off bodies too),
  backslash unescaping, removing spaces (Unicode and zero-width ones on
  text), and base64 decoding, ignoring letter case. Every reading is also
  read with each byte that occurs in no watched form dropped, so no
  separator (a format character, an invalid byte, a control) splits a
  value. An answer too large to read in all those ways is withheld.
  The transport keeps only the status, content type and body, so no other
  header reaches anyone.
- A token, header value, client secret, signing secret or password under 8
  bytes (`echo::MIN_LOGIN_BYTES`) is refused when saved (`check_secrets`),
  except a 1 to 3 character placeholder password on a Basic login whose
  username is an API key (`echo::is_key_username`); one
  saved before that rule is looked for at any length, so any answer holding
  it is withheld.
- `ReqwestTransport`: https only, no redirects, no proxy, 20 s, 1 MiB, and a
  resolver that connects only to public addresses (`hosts::is_public_address`),
  so a name pointed at a private or metadata address is refused at connect.
- The worker run service admits each fetch through the outside-action meter
  before `send` (`workspace_workers`' `WorkerOutsideMeter`).
- A `signing_secret` connection makes no calls: `verify_signature` checks an
  HMAC-SHA256 of a delivery's raw body against its secret (hex or base64,
  optional prefix) with a constant-time compare, for `worker.verifySignature`.

## Start here

- `src/domain/fetch.rs`: the call path. `src/domain/hosts.rs`: host and URL
  rules. `src/domain/service.rs`: owner use cases and login validation.
- `src/domain/ai_use.rs`: the AI's use (`CUSTOM_CONNECTIONS_FOR_ALL` only):
  `ListCustomConnections` lists the team's confirmed connections with a
  login (id, name, host, reads, changes that reach no one; never a login or
  setting) to any member, and `CallCustomConnection` makes one call through
  the same `prepare`/`send` as `worker.fetch`, as any member, under the
  stored login (teammates borrow it, as with a shared app connection). It
  also refuses, unsent, a change that names a person or reads like a send
  (a worker holds those for that person; the AI cannot), and cuts the
  answer at `MAX_ANSWER_CHARS`. The host installs it once
  (`ai_use::install`); `ai_tools` offers both tools only then, and only to
  agent sessions and public MCP, whose gates card every change
  (`agent_egress` `sends_outward`: `CallCustomConnection` with a method
  other than GET/HEAD is outward). The tool is open-world, so every call is
  an outside action on the process meter (`ai_toolset::outside`).

## Scope

- Owns: `custom_connections`, `/custom-connections` routes,
  `CreateCustomConnection` (takes no secret; links to `/app/connect/custom/<id>`),
  with per-field guides (the app's own label, where to click, an optional
  https help page on an allowed host; plain text only) and a test path;
  `POST /custom-connections/{id}/test` makes one GET to it with the stored
  login and answers only an outcome, never the response.
- Not here: the run token, call limits and manifest check → `crates/workspace_workers`;
  the meter → the harness's `AuthOutsideActions`.

## Boundaries

- Depends on: `entity_access` (team standing).
- Used by: `workspace_workers` (domain ports and types only),
  `services/agent_harness_service` (routes, fetch, sealer), `crates/ai_tools` (tool).

## Checks

- `cargo test -p custom_connections --all-features` (`DATABASE_URL` to a
  migrated local Postgres for the repository test; the fetch tests use a
  local wiremock server).

## Gotchas

- Never log a path, header, form or body of a call: they hold logins and
  customer data. Log the connection id, host, method, status, duration, class.
- `ReqwestTransport::for_tests` (plain http, injectable resolver and address
  rule) exists only under `cfg(test)`; production is `ReqwestTransport::new`.
- Deleting a connection does not revoke its login at the API.
- Dev databases only: a connection stored with two hosts before
  `custom_connection_one_host` makes that migration fail its CHECK; delete
  or trim the row first. Production holds no connections.
  `custom_connection_token_host` replaces that CHECK; rows it allowed stay
  valid.
- A call path holds no percent-encoding at all (`access::check_call_path`),
  so an encoded letter cannot slip past a literal template.
- Test connection makes a GET only to a configured, read-named path
  (`prepare_test`, owners and admins only, no declaration needed). Reject
  send-named paths when saved and again when tested, including older rows.
- Descriptions of reads and changes are what people read on the connect page
  and the consent card: plain words, refused with technical terms
  (`access::technical_word`). `confirm_access` (`PUT /{id}/access`, session
  only) keeps a subset of what was proposed; it never adds or relabels.
- The AI tools host wires `NoSealer`: it starts connections, never stores a login.
- Production seals only under KMS (`CUSTOM_CONNECTIONS_KMS_KEY_ID`, key
  policy requires `macro:purpose = custom-connection`); never wire
  `AesGcmSealer` in a deployed host.
- `send` takes one of the connection's 60 calls a minute and 2,000 a
  UTC day (a token request takes another) (`CUSTOM_CONNECTION_DAILY_CALLS`; `ConnectionRepo::take_call`, one
  conditional statement), after the caller's access, send and meter checks.
  `prepare` validates without consuming quota; never count with a read then a write.
- `hosts::MESSAGING_HOST_SUFFIXES` (messaging, email and telephony APIs,
  HighLevel included: it connects through the catalog only) is
  refused on create and on every call, reads too. Writes are also held to
  the run service's write checks in `workspace_workers`.
- Writes are restricted to classified operations: an owner or admin
  confirms each, an operation marked `reaches_people` never runs, and a
  worker must declare each one it uses (`customOperations`, exactly as the
  connection words it). What stays on trust: an operation's
  `reaches_people` flag and a read path's harmlessness are the AI's
  proposal as a person confirmed it; an API that sends from a GET or from a
  change marked as reaching no one is not detected beyond the recipient-key,
  value and do-not-contact checks.
- A change whose body names a person to reach (`body_names_recipient`) is
  not refused by `prepare`: it is marked (`PreparedFetch::names_people`)
  and the caller holds it for its person's approval of the exact call
  (owner decision 2026-11-25; workers do, through `PersonWriteHolds`).

## Related

- `crates/workspace_workers/AGENTS.md` · `README.md` (placement, open work)
