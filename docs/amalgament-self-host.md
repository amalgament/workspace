# Amalgament self-hosted deployment: plan and findings

The white-labeled workspace serves at `console.amalgament.com`; sign-in, billing,
members and keys stay on the Amalgament Platform at `account.amalgament.com`.
Zero Macro branding for users (see `crates/brand`, `apps/web/src/lib/core/constant/brand.ts`).
Macro's CRM and inbox are used; call recording, WhatsApp, Slack import, bots and
analytics are off (PostHog is built in but switched off; see the web build).

## Shape

One EC2 host in us-east-2 (account 123456789012; an SCP denies other regions)
runs the services, Kafka, OpenSearch, Redis and FusionAuth in Docker. Kafka,
OpenSearch and Redis sit on their own `stores` network (no outside access);
the services that fetch arbitrary URLs for users (unfurl, image proxy), the
edge and the non-Rust services are not on it, so a forged request through
them cannot reach a store. Redis also requires a password (`redis-password`,
carried in the services' Redis URLs). Postgres
(`macrodb`, plus a second database for FusionAuth) is Neon or the host's own
`postgres` service, by `settings.database.mode`; the move to the host is in
`docs/amalgament-host-postgres.md`. S3, SQS and DynamoDB
are real AWS resources in us-east-2, reached with the instance role. Background
Lambdas run as scheduled tasks or SQS pollers on the host. A Cloudflare DNS
record points `console.amalgament.com` at the host's edge proxy.

## Findings that shape the work (verified against this tree, 2026-11-03)

- **Region.** `crates/macro_aws_config` forced us-east-1 for every client.
  Now `MACRO_AWS_REGION` (default us-east-1). MSK IAM signing keeps its own
  default; unused here because Kafka is self-hosted.
- **`ENVIRONMENT` couples three things:** queue name suffixes
  (`crates/macro_queues`), service URLs (`crates/macro_service_urls`, defaults
  to `*.macro.com`, overridable with `OVERRIDE_<NAME>`), and whether
  `LocalOrRemoteSecret` values are Secrets Manager names (prod/dev) or literal
  values (local) (`crates/remote_env_var`). Local mode also makes cookie names
  `local-*`, SameSite None, and redirect and invite links point at localhost.
- **Config source.** Deployed services read `APP_SECRETS_JSON` (Doppler) when
  present; otherwise plain env vars.
- **LocalStack switch.** `LOCAL_AWS_URL` is the only switch; unset means real
  AWS with the default credential chain.
- **CloudFront.** Document and email-attachment reads are CloudFront-signed
  outside LocalStack (`DOCUMENT_STORAGE_SERVICE_CLOUDFRONT_*`,
  `EMAIL_SERVICE_CLOUDFRONT_*`). `provision-cloudfront.sh` creates a
  distribution per bucket, readable only with signed URLs; each bucket's
  policy admits only its distribution.
- **Handlers.** Only `document_upload_finalizer_handler` has a container mode
  (`src/bin/local_worker.rs`, S3 `Records` format over SQS). The other ~18
  handlers are `lambda_runtime` binaries on EventBridge schedules, S3 events
  or SQS mappings.
- **S3 fan-out.** Three consumers want doc-storage ObjectCreated events; use
  S3 to SNS to SQS (raw delivery keeps the `Records` format).
- **No in-repo code:** the `WEB_SOCKET_RESPONSE_LAMBDA` job-update Lambda used
  by convert_service and docx_unzip.
- **Cloudflare-side services** (sync-service, lexical-service,
  ai-editing-worker) run on wrangler and D1; Macro runs sync on Durable
  Objects in production.
- **Release builds** use `nix build .#local-stack-binaries`, which copies only
  the crate directories in `.github/workspace-dep-closures.json`; a new crate
  must be added there (see commit ea78c120; `just hakari` currently stops on an
  unrelated `cc` feature-unification error).

## Resource inventory

Source of truth for local names: `tooling/xtask/crates/xtask_local/src/local/resources.rs`.
Production names are `<base>-prod` (`crates/macro_queues/src/lib.rs`); Pulumi
definitions in `infra/stacks/*` give attributes (DLQ maxReceiveCount 5,
visibility 30 s unless set, 14-day DLQ retention).

- Buckets: doc-storage, docx-upload, static-file-storage, macro-email-attachments,
  bulk-upload-staging, call-recording, agent-session-changes,
  github-pull-request-patches. CORS must allow the app origin (browser uploads
  to presigned URLs).
- Tables (pay per request): bulk-upload (PK, SK; GSI DocumentPkIndex on SK),
  connection-gateway-table (PK, SK; GSI ConnectionPkIndex SK+PK),
  static-file-metadata (file_id; GSI owner-index on owner_id),
  search-processing-backfill-jobs (id; TTL expires_at).
- Queues: about 30, listed with env vars in the session inventory; the FIFO
  one is webhook-event-queue.

## Configuration

Decision for open item 1: `ENVIRONMENT=prod`, with every service URL
overridden to its in-network address and every secret in AWS Secrets Manager
under `amalgament/prod/`. Files, all under `infra/amalgament/`:

| File | What it is |
| --- | --- |
| `settings.example.json` | Non-secret inputs: region, account, origins, Neon hosts, resource names, FusionAuth ids, KMS aliases, CloudFront ids, third-party client ids. Copy to `settings.json` on the host. |
| `env/generate.py` | Offline generator. Writes one `<service>.env` per container plus `coverage.json`, and fails unless its checks pass (below). `render` resolves secret references on the host. |
| `secrets.json` | Every Secrets Manager secret the services read: name, description, readers, how to generate it. Names only. |
| `create-secrets.sh` | Creates missing secrets from `/dev/urandom`, `openssl` or `ssh-keygen`, passing values to the AWS CLI as `file://` paths; lists third-party, Neon and Platform values as TODO. |
| `compose.yml` | The host's containers; only the edge publishes 80/443. |
| `compose.egress.yml`, `egress.Caddyfile` | The sandbox egress site, off unless settings `egress_host` is set: its own name on a second address, only the egress paths (`docs/amalgament-sandbox-egress.md`). |
| `imds-guard.sh` | Lets only the services that call AWS reach the instance metadata (see "Instance role and metadata"). |
| `postgres/` | The host postgres service's init script, hourly backup, restore and local tests (`docs/amalgament-host-postgres.md`). |
| `cutover-to-host-postgres.sh` | Moves macrodb and fusionauth from Neon to the host postgres service, and back. |
| `Caddyfile` | Edge: TLS for the console origin and the same path routes as the local headless proxy (`xtask_local/src/local/proxy.rs`), serving the web build at `/app/`. |

### How a value reaches a service

- Plain values (URLs, queue URLs or names, buckets, tables, brand, flags) are
  literal in the env file. Queue vars take the form `resources.rs` binds
  them in (bare name or `https://sqs.us-east-2.amazonaws.com/<account>/<name>`).
- A var the code resolves through Secrets Manager in prod
  (`LocalOrRemoteSecret` fields, `get_secret_value`/`get_maybe_secret_value`
  arguments) holds the secret **name**; the service reads it with the
  instance role.
- Any other secret is written as `sm:<secret name>`. `generate.py render`
  replaces those with values on the host and writes 0600 files to a tmpfs
  (`/run/amalgament/env`); compose reads only that directory. The same var
  can be a name in one service and a reference in another (`MACRO_DB_URL`
  is a name for `connection_gateway`, a value for `email_service`); the
  generator decides per service.
- A service's file carries a secret only when its own crate closure names
  that var.

### Checks the generator enforces

- Every `service_url!` in `crates/macro_service_urls` has an `OVERRIDE_*`
  in every Rust service's file, and no value points at `macro.com` or
  `macroverse.workers.dev`.
- Every env var a service's loader requires is present: `MacroConfig` fields
  without a default that are not optional, plus `env_vars!` types its crate
  closure constructs without handling absence. Dependency binaries
  (`src/main.rs`, `src/bin`) are not scanned; `NOT_ON_PATH` lists the one
  library constructor reached only from a binary.
- Every bucket, table and queue binding in `xtask_local`'s `resources.rs` has
  a value, and every queue except Slack import's exists in `provision-aws.sh`.
- No secret-looking var has a literal value, every secret used is declared in
  `secrets.json`, and each entry's `read_by` matches the scan.

### Outlook on our own Entra app (settings `microsoft`)

Optional block, absent by default. Absent, the generated files are the same
as before the block existed.

```json
"microsoft": {
  "client_id": "<application (client) id>",
  "tenant_id": "common",
  "outlook_connections": true,
  "outlook_sync": true,
  "outlook_writes": true,
  "outlook_push": false
},
"calendar_sync_enabled": false,
"calendar_scope_enabled": false
```

| Key | Writes | To |
| --- | --- | --- |
| `client_id` (a GUID) | `MICROSOFT_CLIENT_ID`, `MICROSOFT_TENANT_ID`, `MICROSOFT_CLIENT_SECRET` (`sm:` reference to `microsoft-client-secret`) | `authentication-service` |
| `tenant_id` | Default `common` (any directory plus personal accounts); or `organizations`, `consumers`, or one directory's GUID | with `client_id` |
| `outlook_connections` | `OUTLOOK_CONNECTIONS_ENABLED=true` | `authentication-service`, `email_service`, `email_pubsub_workers` |
| `outlook_sync` | `OUTLOOK_SYNC_ENABLED=true` | `email_service`, `email_pubsub_workers`, `calendar_service` |
| `outlook_writes` | `OUTLOOK_WRITES_ENABLED=true` | `email_service`, `email_pubsub_workers`, `calendar_service` |
| `outlook_push` | `OVERRIDE_EMAIL_SERVICE_URL=<app_origin>/email` | `email_pubsub_workers` only |
| `calendar_sync_enabled` (top level) | `CALENDAR_SYNC_ENABLED=true` | `calendar_service` |
| `calendar_scope_enabled` (top level) | `CALENDAR_SCOPE_ENABLED=true` | `authentication-service` |

The switches default to false and are written only when true.
`outlook_connections` needs `client_id`. A wrong type or an unknown key
stops the generator with a message naming the key.

The secret `microsoft-client-secret` is in `secrets.json`, so the host role
may read it only after `provision-host.sh` has been run again from this
release. Run it before setting `client_id`, or `render` fails with "cannot
read secret".

The Entra app's redirect URI is `<app_origin>/auth/oauth2/microsoft/callback`;
the edge already routes `/auth/*` to the authentication service.

How the pieces fit (checked against the code, 2026-11-17):

- **Which consent the web app starts.** `GET /auth/link/email/providers`
  answers `outlook_native: true` when the authentication service holds the
  Microsoft credentials. The web app then starts Outlook at
  `POST /link/outlook`, not at Composio
  (`apps/web/src/lib/core/email-link/outlook-route.ts`). Gmail is unchanged
  and still starts at Composio. `outlook` in the same answer says whether new
  Outlook accounts are admitted (`outlook_connections`).
- **An Outlook inbox already connected through Composio** keeps syncing
  through Composio and its Reconnect button still goes to Composio. It is
  not moved. Connecting the same mailbox again as a new inbox through our
  own app is refused as an identity conflict and makes no second link
  (`decide` in `crates/email/src/domain/mailbox/initialization.rs`: the
  Composio link has no Microsoft tenant id). To move one, remove the inbox
  and connect it again.
- **FusionAuth provider.** The consent start looks up a FusionAuth identity
  provider named `microsoft` and answers 404 without it. It is a name only:
  consent, code exchange and refresh go straight to Microsoft. A fresh
  install gets it from `env/kickstart.py` (disabled, off for the
  application, no secret). An existing FusionAuth needs it added once
  through the FusionAuth API with the same object
  (`kickstart.microsoft_identity_provider`).
- **Calendar.** With `calendar_sync_enabled` off the calendar service imports
  nothing for any provider: the scheduler is parked, backfills requeue, and
  the Outlook calendar loops (which also need `outlook_sync`) do not start.
  With `calendar_scope_enabled` off, an Outlook consent asks for mail only.
  Turning the scope on changes nothing for an existing grant; it only lets
  a later consent ask for `Calendars.ReadWrite`. Turning sync on starts
  calendar import for every connected account that has a calendar grant,
  Google accounts connected through Composio included.
- **Graph push.** Off, Outlook mail is polled about every two minutes. With
  `outlook_push` the mail workers open Graph subscriptions that call
  `<app_origin>/email/outlook/webhook/{id}` (the edge routes `/email/*`).
  That route takes no sign-in: a call counts only when its `clientState`
  hashes to the value stored for that subscription id, and it carries no
  mail, only a nudge to sync.

### Operator steps

1. Build binaries: `nix build .#local-stack-binaries` and copy them
   dereferenced (`cp -L result/bin/* /opt/amalgament/bin/`). Replace
   `authentication_service` with the one from
   `nix build .#deploy-service-binaries-authentication-service`: the
   local-stack build has `return_passwordless_code`, which returns login
   codes in the HTTP response.
2. Build the web app for production (no `VITE_GATEWAY_ORIGIN`, so its
   services resolve to the console origin) and place it in
   `/opt/amalgament/web`.
3. Neon mode (host mode: see `docs/amalgament-host-postgres.md`; init.sh
   makes the roles and databases). On Neon create the `macrodb` and `fusionauth` databases (both owned by
   `macrodb_owner`, the role in `settings.neon.fusionauth_user`); run the
   MacroDB migrations. Apply
   `20261107150552_ai_pricing_long_tier_and_model_catalog.sql` before starting
   binaries with the price gate: the harness, document storage, trigger and
   email focus services load the price index at startup and refuse to start
   when the schema is missing.
4. Create the KMS keys named in `settings.kms` (done 2026-11-04, rotation on;
   `provision-aws.sh` does not). After step 5, derive the public half of
   `cloudfront-signer-private-key` (`openssl rsa -pubout`) and run
   `./infra/amalgament/provision-cloudfront.sh <public pem>`; it prints the
   `settings.cloudfront` values (done 2026-11-04: key `K2024IFK8CEBAB`,
   distributions `EFCHVY93U4D6O` documents and `E1F2W5K9UKX8RM` attachments).
5. `./infra/amalgament/create-secrets.sh --placeholders`, then
   `./infra/amalgament/neon-secrets.sh --project-id <neon project>` for the
   macrodb URL and FusionAuth DB password, then create the remaining TODO
   secrets it lists (the bridge key, Google OAuth and the AI provider
   keys). Then the CloudFront part of step 4.
6. `python3 infra/amalgament/env/generate.py --settings settings.json --out /opt/amalgament/env`,
   then on each boot
   `python3 infra/amalgament/env/generate.py render --in /opt/amalgament/env --out /run/amalgament/env`.
7. `python3 infra/amalgament/env/kickstart.py --settings settings.json --out /opt/amalgament/kickstart/kickstart.json`.
   Every secret in it is a `#{ENV.KICKSTART_*}` reference that
   `fusionauth.env` supplies. It always creates the `google` and
   `google_gmail` identity providers, because agent_harness_service and
   mcp_auth_proxy exit at boot without `google_gmail`. They are created
   disabled until `third_party.google_client_id` is a real Google OAuth
   client. FusionAuth applies a kickstart only once, so enter
   `google-client-secret` before the first start, or enable the providers
   later through the FusionAuth API. Start FusionAuth once with
   `runtime_mode` `development` (schema and kickstart), then set
   `production`.

   The populate-JWT lambda is the unlicensed variant unless
   `fusionauth.licensed_lambda` is true. Without a FusionAuth license, tokens
   carry no `root_macro_id` or `macro_organization_id`, and FusionAuth never
   calls the populate-JWT webhook, so the bridge's membership recheck runs
   only on `/jwt/refresh`.
8. `./infra/amalgament/deploy-sync-worker.sh`, then on the host
   `sudo ./infra/amalgament/setup-host.sh --settings ... --binaries ... --web ...`
   (add `--yes` when it asks to change the metadata guard), which does steps 6 and 7, checks that the required AI and bridge secrets
   are real and that macrodb has this checkout's migrations, validates compose
   and the Caddyfile, creates the Kafka topics and the OpenSearch search
   indices (`infra/stacks/opensearch/helpers/scripts/create_indices.ts`, in a
   `oven/bun` container on the `stores` network; without them search answers
   "unable to search"), starts the stack and waits for every health check
   (every service the compose file runs, including created and exited
   containers). Re-running it after an install that swapped
   `/opt/amalgament/{bin,src,web}` recreates every container with a bind
   mount from those folders: the folders' inodes become the
   `amalgament.install-tree` label those services carry, so a swap changes
   their config. Kafka, OpenSearch and Redis have no such mount and are not
   touched. Run compose through `setup-host.sh`: a bare `docker compose up -d`
   has no `AMALGAMENT_INSTALL_ID`, so the label reads `unset` and every
   labelled container, postgres included, is recreated.
   Point DNS for the console origin and for `login.amalgament.com`
   (`fusionauth_public_origin`, FusionAuth's public OAuth pages only) at the
   host. The Google OAuth client's authorized redirect URI is
   `https://login.amalgament.com/oauth2/callback`. Caddy obtains both
   certificates, so both records must reach the host on 80/443 (DNS-only, or
   switch Caddy to a Cloudflare origin certificate).

### Web build

Build the web app on a machine with enough memory, then copy `apps/web/dist`
to the host's `--web` directory (the edge serves it; no restart needed):

```
infra/amalgament/build-web.sh
```

The script sets the origins and every feature flag. The upstream app turns
features on through PostHog, which this deployment does not run, so a flag
without a build-time value is off; the script turns on each flag the
upstream app turns on in development and lists the ones kept off, with the
reason. Change a flag there, not on the command line.

- `VITE_APP_ORIGIN`: links and the sync origin.
- `VITE_ACCOUNT_ORIGIN`: `/login`, `/signup` and the welcome page send the
  browser to the platform, which hands a signed-in person back. Billing and
  credit links go to the billing tab of the organization linked to the
  workspace's own team (`/orgs/<id>?tab=billing`, `useAccountBillingUrl`),
  never the platform's bare `/billing`, which picks from the browser's
  platform session. "Account and billing" (the rail's business menu and
  Settings > Billing) opens that organization's page, `/orgs/<id>`, which,
  unlike the site's home, does not send a signed-in person back here. A
  support seat gets that page but no purchase link; a team with no linked
  organization gets neither.
- `VITE_ENABLE_AMALGAMENT_SURFACES` is on (`amalgamentSurfaces` in
  `apps/web/src/lib/core/constant/featureFlags.ts`). Settings > Billing is one
  card linking to the account site, Usage is hidden, the web client never calls
  the Stripe checkout, portal or plan routes, and paywalls never offer a Macro
  plan (`ACCOUNT_LIMITS` in `PaywallState.tsx`). Developer surfaces are hidden:
  code reviews, code mode, coding preferences, runtimes, Cursor, agent API
  keys, API Keys, Bots, GitHub, git blame and the composer's pull requests.
- `VITE_ENABLE_AD_TRACKING` stays off. The Google Analytics, Google Ads,
  Tag Manager and Meta Pixel IDs in `apps/web/src/lib/analytics` belong to the
  upstream app's ad accounts; with the flag off none of those tags load and
  no event or identity is sent to them.
- PostHog (our US Cloud project) is built in but dark:
  `VITE_POSTHOG_ENABLED=false`, with `VITE_POSTHOG_API_KEY` (a public browser
  key) and `VITE_POSTHOG_HOST` set. The build fails if a key has an empty or
  Macro host (`apps/web/scripts/posthog-host-guard.ts`). Turn it on only once
  the cookie notice and privacy policy describe it. When on, the app skips
  PostHog for a visit with Global Privacy Control, keeps nothing in cookies
  or browser storage, identifies people by a salted hash of the account id
  (the account id embeds the email), and scrubs every event in `before_send`
  (`apps/web/src/lib/analytics/posthog-privacy.ts`: no contact details,
  names, titles, content, search text or money; nothing but the page view on
  Settings > Billing and Usage; replay masks all text, inputs and text
  attributes and skips billing, usage and agent transcripts).
  `VITE_POSTHOG_REMOTE_FLAGS=none` keeps PostHog from serving any feature
  flag, so an empty or misconfigured project cannot switch a surface on.
  The console has no Content-Security-Policy today; one added later must
  allow `connect-src https://us.i.posthog.com` and `script-src
  https://us-assets.i.posthog.com` (the recorder loads from there).

### Cloudflare-side services

- **sync-service** is required: documents load and save through it. It runs
  on Cloudflare as worker `amalgament-sync`
  (`services/sync-service/wrangler.toml` `[env.amalgament]`), with Durable
  Objects, D1 `amalgament-sync-user-peer-mapping`, two KV namespaces and R2
  bucket `amalgament-sync-document-snapshots` in the Amalgament Cloudflare
  account. The edge proxy forwards `/sync` to it (`edge.env` `SYNC_UPSTREAM`
  from `settings.sync_service_url`, Host rewritten to the worker's). Deploy
  and set its secrets with `infra/amalgament/deploy-sync-worker.sh` after
  step 5. The `workerd` compose profile (sync under `wrangler dev --local`,
  state in the `sync_state` volume) is for testing only: it holds the only
  copy of document state, with no snapshot bucket.
- **lexical-service** is a Bun server, not a worker; it runs on the host
  (`lexical_service`). Its image build needs a GitHub Packages token for the
  `@macro-inc` scope.
- **ai-editing-worker** has three states, set by `ai_editing` in
  `settings.json` (default `off`). See "AI editing worker states" below.
  In every state the Caddyfile answers 404 for `/ai-editing` and the web
  build turns `INLINE_AI_EDITING` off.

Not on this host: convert service (its URL is an unresolvable `.invalid`
name), the delete and text-extraction Lambdas, WhatsApp, Slack import, call
recording, analytics and telemetry collectors.

### AI editing worker states

Two of the worker's routes call OpenAI and Anthropic on our keys with only a
document-token check: no prepaid-credit reservation and no usage row. They
are `POST /edit` (the `EditDocument` tool) and the `edit` action of
`POST /canvas` (`EditCanvas`). The other routes run no model: canvas read,
render and apply, spreadsheets, Word documents, inline comment marks, form
edits and trace deletion.

`ai_editing` in `settings.json` picks what runs, and the AI is offered only
the tools that can work in that state:

| State | Worker | Tools offered to the AI |
| --- | --- | --- |
| `off` (default) | does not run | none that needs the worker. Markdown edits use `ReplaceDocumentContent`. `CreateDocument` refuses spreadsheets and canvases and points to a database. |
| `mechanical` | runs with `AI_EDITING_LLM_ROUTES=off` and no provider key | everything except `EditDocument` and `EditCanvas` |
| `full` | every route, with the provider keys | everything. `setup-host.sh` refuses this state. |

`generate.py` writes `AI_EDITING_MODE` into every Rust service's env file
(the harness and document_storage_service assemble the AI tools from it) and
`AI_EDITING_LLM_ROUTES` and `SYNC_WS_BASE` into `ai_editing_worker.env`. The
provider keys go into that file only in `full`. With the routes off the
worker answers a fixed refusal (HTTP 403, code `llm_routes_off`) on both
model routes before doing any work, and reads no provider key
(`services/ai-editing-worker/AI_EDITING.md`, "Model routes switch").

The mechanical routes run no model, so they hold no credit and record no
usage. Nothing about who is charged changes in any state.

To turn on `mechanical` (not done on any host yet):

1. Set `"ai_editing": "mechanical"` in `/opt/amalgament/settings.json`.
2. Run `setup-host.sh` with `COMPOSE_PROFILES=ai-editing` in its
   environment. It refuses the profile in any other state, refuses the
   setting without the profile, checks that the rendered worker env file has
   the routes off and no provider key, and after start asks the worker for
   both model routes and requires the fixed refusal.
3. No new secret is needed. The worker's file holds no secret in this state.

Known gaps before that works on a host:

- `docker/ai-editing-worker.Dockerfile` copies no source. The local stack
  mounts the repository, with its installed `node_modules`, at `/app`;
  `compose.yml` here mounts nothing, so the container has no worker to run
  and restarts. `setup-host.sh` then fails its settle check. The image needs
  the repository, a `bun install` and the generated sandbox built in.
- Canvas render, and canvas edits that measure text, need a headless
  Chromium the worker can reach (`CANVAS_BROWSER_URL`) and the web app's
  `canvas-render.html` (`CANVAS_RENDER_URL`). This host runs no browser and
  the image passes neither value, so `RenderCanvas` fails with a clear
  message until one is added. Canvas read needs neither.
- The worker joins documents on the sync service at `SYNC_WS_BASE`
  (`settings.sync_service_url` as a websocket URL), so it needs outbound
  HTTPS to the deployed sync worker. It needs no other egress and no AWS
  access, and keeps no state on disk that matters (wrangler's local D1 trace
  store is written only by the model route).
- Memory: the worker idled at about 0.8 GB in the local stack ("Host size").
  A browser for canvas render would add to that.

### Search indexing

`search_processing_service` indexes from three inputs; the README in
`services/search_processing_service` has the detail.

- **Kafka events** from the Rust services on this host. A markdown
  document's text is the exception: its content event starts at the sync
  worker, which calls
  `POST /dss/internal/documents/<id>/sync-content-updated` on the workspace
  origin with the internal key (the Caddyfile lets exactly that route, plus
  `snapshot` and `interaction`, through). The worker logs and drops a failed
  call, so a wrong worker secret or an unreachable origin shows up only as
  documents missing from search.
- **No upload event.** Upstream relays a finished upload to search from a
  Lambda (`services/search_upload_handler`) that does not run here. The queue
  `example-search-upload-s3-events` is provisioned and subscribed, and
  nothing reads it.
- **The reconcile task** covers both: every two minutes it indexes whatever
  changed in the databases since its watermark, and on its first run and once
  a day it sweeps everything but email. A new document is findable by name
  from its creation event; an uploaded file's text follows within about one
  reconcile interval of the upload finalizing.

`CALENDAR_SEARCH_ENABLED=true` is generated for every service: `setup-host.sh`
creates the calendar index, so calendar events are indexed and searched.
Search results are filtered by access at query time (owner, or the entity ids
the caller can open, read from Postgres), so sharing takes effect without
reindexing.

## Instance role and metadata (2026-11-12)

The host reaches AWS with one instance role. Before this change any
container could take that role from the instance metadata service (IMDS) and
read every secret under `amalgament/prod/`. Two limits now apply.

**Which secrets the role may read.** Exactly the names in `secrets.json`,
each as `arn:...:secret:amalgament/prod/<name>-??????` (`provision-host.sh`).
That list covers both database modes, because the cutover reads both. Who
reads them, from `generate.py generate` on this tree:

- Read by the services at run time, by name, with the role (19 in either
  mode): `apollo-api-key`, `cal-event-type-content-names`,
  `cal-webhook-secret`, `cloudfront-signer-private-key`, `composio-api-key`,
  `fusionauth-api-key`, `fusionauth-client-secret`, `github-sync-app-pem`,
  `github-webhook-secret`, `google-client-secret`, `internal-api-key`,
  `jwt-signing-secret`, `macro-api-token-private-key`,
  `macro-api-token-public-key`, `mcp-credentials-key`, `stripe-secret-key`,
  `stripe-webhook-secret`, `url-signing-hmac`, and `macrodb-url` (neon mode)
  or `macrodb-host-url` (host mode). Twelve services do this (below).
- Read only by `generate.py render` in `setup-host.sh`, as root on the host:
  every other entry in `secrets.json` (the AI provider keys, the bridge key,
  the Postgres and FusionAuth database passwords, the OpenSearch password and
  the rest). image_proxy_service also gets `jwt-signing-secret` and
  `macro-api-token-public-key` this way, as values (below).
- Also on the host: `cutover-to-host-postgres.sh` (`macrodb-url`,
  `fusionauth-app-db-password`) and ops scripts that read
  `fusionauth-api-key` and `macrodb-host-url`. All are in the list.

The render still runs on the host with the role. Moving it to the operator
was considered and not done: `setup-host.sh` runs on every release install
and after every reboot, through non-interactive SSM, so the values or
short-lived credentials would pass through SSM command parameters, which SSM
keeps. It would also gain little. The runtime set already gives any of the 12
services the database URL, the JWT signing secret, the internal API key and
the token signing key. Separating those services from each other needs a
role per service, which needs a credential relay on the host. That is a
larger change, left open.

**Which containers may reach the metadata service.** These call AWS with
the role at run time (direct `aws-sdk-*` or `secretsmanager_client`
dependencies in each crate's `Cargo.toml`, and `*_SECRET_KEY` /
`*_SECRET_NAME` names in their env files):

| Service | AWS use |
| --- | --- |
| authentication-service | Secrets Manager, SQS, SES, KMS |
| connection_gateway | Secrets Manager, DynamoDB |
| contacts_service | Secrets Manager, SQS |
| document_storage_service | Secrets Manager, S3, SQS, DynamoDB, SES (sign-in codes for published apps stored as invite-only before apps went public only, only when settings `published_apps.enabled`) |
| document_upload_finalizer | S3, SQS, Secrets Manager |
| email_service, email_pubsub_workers | Secrets Manager, S3, SQS |
| calendar_service | Secrets Manager, SQS |
| notification_service | Secrets Manager, SQS, SES |
| search_processing_service | Secrets Manager, S3, SQS, DynamoDB |
| static_file_service | Secrets Manager, S3, SQS, DynamoDB |
| agent_harness_service | Secrets Manager, S3, SQS, DynamoDB, KMS |

No AWS use: edge (Caddy), fusionauth, postgres, kafka, opensearch, redis,
unfurl_service (no AWS crate in its closure, no secret names),
websocket_service, lexical_service, sync_service and ai_editing_worker (no
`@aws-sdk` package), and image_proxy_service.

app_test_runner (services/app-test-runner, the browser behind TestApp) has
no network at all (`network_mode: none`) and holds no secrets. The harness
reaches it over a Unix socket on the `app_test_socket` volume, which only
the two of them mount (the runner listens, the harness connects), so a
compromised browser can reach neither the metadata address nor any
service. Settings `app_test_runs` (default true) writes
`APP_TEST_RUNS_ENABLED` to the harness; false leaves the container idle and
TestApp off.

image_proxy_service fetches user-supplied URLs, so a flaw there must not
reach the role. Its only AWS use was reading its two JWT secrets from
Secrets Manager at startup. Now `generate.py` renders them into its env file
as values (`resolved_secrets` in `RUST_SERVICES`), the service reads them
from the environment (`ResolvedEnvSecrets` in its `main.rs`), and it has no
AWS client. It is not pinned, so the guard blocks it, and `setup-host.sh`
checks that.

**How.** The instance keeps hop limit 2 with IMDSv2 required, the IPv6
endpoint off and tags off (`provision-host.sh`). Hop limit 1 would cut off
the 12 services, which run on the compose bridge network. Host networking
for them is not possible (they all listen on 8080 and find each other by
compose name), and a credential relay is new security-critical code. So:

- `compose.yml` gives the `internal` network a fixed subnet
  (`10.250.0.0/24`), a fixed bridge name (`amg-internal`), and a dynamic
  range (`10.250.0.128/25`) outside `10.250.0.0/27`. The 12 services hold
  fixed addresses in `10.250.0.0/27`.
- `imds-guard.sh` puts a chain in `DOCKER-USER` that lets traffic to
  `169.254.169.254` through only from `10.250.0.0/27` arriving on
  `amg-internal`, and rejects the rest. Host processes (the SSM agent,
  `render`, `backup.sh`) do not pass that chain.
- Every service drops `NET_RAW`, so no container can forge an allowed
  source address on the bridge.
- The `amalgament-imds-guard` unit applies the chain before Docker starts,
  and Docker requires it: if the guard fails, Docker does not start.
- `amalgament-imds-guard-check.timer` checks the chain every 5 minutes. On
  drift (a firewall reload, a hand edit) it logs an error, sends a
  fixed-text alert to `settings.database.alert_topic_arn`, re-applies the
  chain, and the check unit shows failed.
- After the stack is healthy, `setup-host.sh` checks that only pinned
  services hold allowed addresses, that the edge and image_proxy_service
  cannot reach the metadata service, and that authentication-service still
  gets an IMDSv2 token.

A new service that calls AWS needs a fixed address in `10.250.0.0/27`, a row
above, and an `imds-guard.sh` run (setup-host.sh does it). IMDSv2 also stops
a plain GET through an SSRF in a service that may reach the metadata
service: a token needs a PUT with a custom header.

### Hardening runbook (owner)

Run in this order. Every script prints live against wanted and asks before a
change; read the output, then answer `y` or re-run with `--yes`.

1. Laptop: `AWS_PROFILE=amalgament ./infra/amalgament/provision-host.sh --settings <settings.json>`.
   Expect two prompts on the first run: the role policy (the `Secrets`
   resource becomes a list of names, and `DatabaseBackupsLock` is added) and
   the instance metadata options (`HttpProtocolIpv6` and
   `InstanceMetadataTags` become `disabled`; hop limit stays 2). Any `-`
   line naming a secret not in `secrets.json` is a secret the host loses;
   stop if something still needs it.
2. Laptop: `AWS_PROFILE=amalgament ./infra/amalgament/provision-aws.sh`.
   Backup protection prompts, in order: break-glass role, its policy, the KMS
   key, bucket default encryption, Object Lock (permanent), bucket policy.
   See `docs/amalgament-host-postgres.md`, "Backups".
3. Laptop, required before going on: the break-glass MFA test in
   `docs/amalgament-host-postgres.md` ("Restore (break-glass)"):
   `aws sts get-caller-identity --profile example-breakglass` must print
   the break-glass role. If it is refused, re-run step 2 with
   `BREAKGLASS_TRUST_ARN` set to an IAM user that has an MFA device, and
   test again. Without a working break-glass role no one can read a backup.
4. Host: add `"backup_kms_key": "alias/example-db-backups"` to
   `database` in `/opt/amalgament/settings.json`.
5. Host: install the release as usual. The release install script calls
   `setup-host.sh` without `--yes`, so the first run stops at "metadata guard
   needs changes" after printing the rules and the network change. Read
   them, then run `setup-host.sh` once more with `--yes` (through SSM, as
   root, same arguments). That run recreates the compose network, so every
   container restarts once: a few minutes of downtime. Later runs need no
   `--yes` while nothing changes.
6. Check, on the host:
   - `systemctl is-enabled amalgament-imds-guard` says `enabled`, and
     `/usr/local/sbin/amalgament-imds-guard check && echo ok` says `ok`.
   - `systemctl list-timers amalgament-imds-guard-check.timer` shows a next
     run within 5 minutes. To test the alert without leaving a gap, in one
     line: `iptables -D DOCKER-USER 1; systemctl start amalgament-imds-guard-check.service`
     (removes the jump, then runs the check at once). An alert email
     arrives, `journalctl -u amalgament-imds-guard-check.service -n 20`
     shows `ERROR`, and `amalgament-imds-guard check` passes again.
   - `setup-host.sh` ended with `edge and image_proxy_service blocked; authentication-service reaches the instance role`.
   - An email with a remote image still renders (image_proxy_service reads
     its JWT secrets from its env file now).
   - Sign in, open a document, upload a file, search it (S3, SQS, Secrets
     Manager paths still work).
   - After a reboot, `iptables -S AMG-IMDS` still shows the three rules before
     `setup-host.sh` runs again.
   - `aws ec2 describe-instances --instance-ids <id> --query 'Reservations[0].Instances[0].MetadataOptions'`
     shows `HttpTokens` `required`, hop limit 2.

## Monitoring

Every alert goes to the SNS topic `example-alerts` in `us-east-2`
(`settings.database.alert_topic_arn`), which emails the owner. Alert text is
fixed: host or site, a name, a count or percent, the time, where to look. No
alert carries log content.

| What | Where it runs | When it alerts |
| --- | --- | --- |
| Console and login down | Lambda `amalgament-uptime-probe` (us-east-2, every minute, off the host; `infra/amalgament/uptime/`) | `https://console.amalgament.com/auth/health` or `https://login.amalgament.com/oauth2/authorize` not 200 for 3 minutes in a row, or the probe stopped reporting (alarms `amalgament-uptime-console`, `amalgament-uptime-login`); an OK email on recovery |
| Instance down | CloudWatch EC2 status alarms | Instance or system status check fails |
| Disk | `amalgament-alert-disk.timer`, every 5 minutes (`monitor/host-alerts.sh disk`) | Root filesystem over 80%; once, then quiet until under 75% |
| Money and ops log alerts | `amalgament-alert-logs.timer`, every 5 minutes (`monitor/host-alerts.sh logs`) | agent_harness_service, document_storage_service or authentication-service logged an allow-listed name since the last run: every `alert = "..."` name in the code, plus `ai provider account unavailable` and `automatic credit reload failed`. One email per name, at most hourly; counts in between are carried |
| Console server errors | `amalgament-alert-http5xx.timer`, every 5 minutes (`monitor/host-alerts.sh http5xx`) | The edge proxy answered with a 5xx since the last run, counted per route group from its access log (Caddyfile: method, status, duration, route group only; no IP, query or headers): 1 in code-executions, or 5 in notifications, the rest of agent-harness, or other. One email per group, at most hourly; counts in between are carried |
| Metadata guard drift | `amalgament-imds-guard-check.timer`, every 5 minutes | See Instance role and metadata |
| Backups | `amalgament-pg-backup-alert.service`, `amalgament-pg-backup-check.timer` (hourly, host database mode) | A backup run failed; the last good backup is over 7200 s old |
| AI Gateway credit | `amalgament-alert-gateway.timer`, every 10 minutes, only with settings `anthropic_via` `vercel` (`monitor/gateway-credits.sh`) | The Vercel AI Gateway balance (`GET https://ai-gateway.vercel.sh/v1/credits`, key from `amalgament/prod/ai-gateway-api-key`, passed on stdin) is under $10: at once on entering each band (under $10, under $2, at or under $0), then at most every 12 hours while low; or it could not be read 3 runs in a row. Each read is also CloudWatch metric `Amalgament/AIGateway` `CreditBalance`, which needs `cloudwatch:PutMetricData` for that namespace on the instance role (`provision-host.sh` adds it, statement `GatewayBalanceMetric`; run it to apply). The harness's `ai gateway out of credit` log line alerts through the log alerts above |

A new `alert = "..."` name in code must be added to `LOG_ALERTS` in
`monitor/host-alerts.sh`; `monitor/test-host-alerts.sh` fails until it is.
Alert state lives in `/var/lib/amalgament/alerts`.

No traces or OTLP metrics leave the host: no collector runs there, so the
generator writes `OTEL_EXPORTER_OTLP_ENDPOINT=` (empty, export off in
`macro_entrypoint`) and `OTEL_TRACE_FILTER=off`. Logs stay in `docker logs`.

Check on the host after an install:

```bash
systemctl list-timers 'amalgament-*' --no-pager
sudo systemctl start amalgament-alert-disk.service amalgament-alert-logs.service
journalctl -u amalgament-alert-disk.service -u amalgament-alert-logs.service -n 20 --no-pager
docker exec "$(docker ps -q -f label=com.docker.compose.service=agent_harness_service)" env | grep '^OTEL_'
```

Tests: `infra/amalgament/monitor/test-host-alerts.sh` (stubbed df, docker
and aws), `infra/amalgament/monitor/test-gateway-credits.sh` (stubbed aws and curl) and `python3 -m unittest test_generate` in `infra/amalgament/env`.

## Host size (measured 2026-11-04)

Idle footprint from `docker stats --no-stream`, three minutes after
`just stack up --binaries-dir` on an m7i.2xlarge, release binaries, no users:

- Whole local stack: about 5.2 GB.
- Host Postgres (added later) is capped at 4 GB, with 1 GB shared buffers.
- Containers this host runs in production: about 4.2 GB. Excluded are
  LocalStack, both local Postgres containers (Neon in production), Mailpit,
  the analytics proxy, the SDK webhook relay, the local CDN emulator and
  WhatsApp.
- Largest: OpenSearch 1.1 GB (1 GB heap), ai-editing worker 0.8 GB, Kafka
  0.7 GB, FusionAuth 0.66 GB, sync worker 0.35 GB. Each Rust service is
  5 to 105 MB. CPU at idle is under 10% of one core per container.

Memory, not CPU, sets the size. A 16 GB host leaves about 3.5 times the idle
footprint for load and page cache; 8 GB leaves under 2 times, too tight once
search indexes grow.

## Open

1. Environment mode: decided, prod mode (see Configuration).
2. Create the resources: `infra/amalgament/provision-aws.sh`; the service KMS
   keys (`settings.kms`) and CloudFront are still manual. The backup key is
   scripted.
3. Run handlers on the host.
4. First-arrival provisioning in the bridge: built; see "First arrival" in
   `docs/amalgament-identity-bridge.md`. Not yet run against a real FusionAuth.
5. End-to-end check: sign up on account.amalgament.com, land in the
   workspace, create a doc, upload a file, search it.
