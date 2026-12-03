# app_publishing

## What it is

Publishing a workspace app (`crates/workspace_apps`) at a link for people outside the workspace (Amalgament). It owns the publication policy, the publication store, the owner's routes and AI tools, and the signed bridge the published-apps runtime calls for every visitor request.

## How it works

- Published apps are public only (owner decision 2026-11-21). `publish` refuses `Audience::Invite` and any invites with `Invalid` (400), so every new or republished publication is open to anyone with the link. The `Invite` variant, the stored `audience`/`invites` columns and the sign-in path stay so a publication stored as invite before then keeps loading and keeps asking its invitees to sign in; republishing it makes it public and ends its sessions, and unpublishing deletes it. The bridge's `invite_start`/`invite_verify` actions stay because the runtime in `amalgament-publish` calls them.
- `policy_for(manifest, named_queries, PublishRequest)` refuses a version that reaches personal records (contacts, companies, tasks, documents, projects). Otherwise it keeps exactly what the owner ticked: named queries over declared read tables that don't depend on the viewer, and insert-only grants to declared write tables, limited to chosen column ids.
- `Publishing` (`domain/service.rs`) is the use cases. `publish` pins the app's current version, keeps the link on republish and ends every sign-in. The link never changes: `app_publication_slugs` keeps each app's link name after it is taken down, and a later publish reuses it (`PublicationRepo::kept_slug`). It refuses (`NotApproved`, 409) a version the owner neither wrote nor allowed with exactly its rights, the same consent the workspace needs to run it, so a teammate's edit is not published unseen. Visitor calls (`page`, `query`, `add_row`, `run_action`, `start_sign_in`, `finish_sign_in`) find the publication by slug, check the invite sign-in, judge the call with `authorize`, count it against `Limit`, and only then reach data.
- `run_action` runs one of the pinned version's named actions for a visitor only when `visitor_actions::visitor_action` passes it: an `addRow` action to a table the inserts grant, every input and fixed column granted, and no viewer value (a visitor is no workspace person). Its plain inputs become cells by the table's column types (`PrincipalData::table`, sampled as the owner) through `workspace_apps::domain::actions::action_cells`, and then it goes through the same check, grant and limits as `add_row` (`add_visitor_row`). Any other action answers `NotAvailable`, which the bridge sends as error `not_available` (403). `PublishedPage.actions` lists the runnable ones, and `visitor_reach` reports the ones the code runs that visitors can't (`actions_not_available`, with why).
- Visitor data calls run as a `Principal`: the publication, narrowed to its policy and bounded by the owner's current access (`OwnerBoundData` calls the apps data port and the query service as the owner). It is not a separate account with its own grants.
- Stored invite audiences: a 6-digit code by email (only its hash is stored, 10 minutes, 5 tries), traded for a 12-hour bearer token (only its hash is stored). Republishing or unpublishing ends every session; unpublishing keeps the link name.
- Routes: owner `GET/PUT/DELETE /app-publications/{id}` (owner receipt); runtime `POST /published-apps/v1/bridge`, HMAC-signed with `webhook_signature` over `"{timestamp}.{body}"`, with the action inside the body. The contract is mirrored by the runtime in the `amalgament-publish` repository (`sites/published-apps`).
- `visitor_reach::visitor_gaps` scans the pinned version's script for `workspace` calls the published runtime does not answer (everything but `runQuery`, `addRow`, `runAction` for a visitor action, `toast` and `me`, which answers `null`) and for named queries it runs that the owner did not choose. `visitor_reach/sites.rs` names where each is used (the event handler or named function around it, such as "the submit handler on form"; a text scan that only names a place when the braces make it clear) in `VisitorGaps.uses`. `PublicationView.visitor_gaps` carries them, and the tools turn them into `visitorsCannotUse` (each call or action with its handlers, which must be empty for a page meant for visitors) and `visitorNote`, so the owner hears what visitors miss (typically a list reloaded with `readRows` after an add). It only warns. The runtime defines every method of the workspace frame's `workspace` object and rejects such calls with an Error whose `code` is `'not_available'`, never leaving one undefined (`sites/published-apps/_app/shell.js` in `amalgament-publish`; `publication.test.ts` fails when the frame gains a method that is in none of `PUBLISHED_CALLS`, `FRAME_HELPERS` or `UNAVAILABLE_CALLS`); the web card's `visitorGaps` (`apps/web/src/features/block-app/core/publication.ts`) mirrors the scan, so change the three together.
- `PublicationView.changed_by` names (first and last name from `macro_user_info`, never an email; `None` reads "a teammate") every version someone other than the owner saved since the last publish: on publish, those it put live; on a read, those after the live version up to the app's current one. It is a notice, never a block (owner decision 2026-11-21); the `NotApproved` consent check is what blocks. The tools return it as `changedBy` lines ("Version 2 was changed by Ada Lovelace."), and the web card computes the same from the versions list and the name cache (`changedVersions` in `core/publication.ts`).
- AI tools: `ReadPublication` and `UnpublishApp` on every host; `PublishApp` as a user tool on agent sessions (`publishing_review_toolset`, reviewed in the turn) and as a plain tool on the public MCP server (`publishing_mcp_toolset`), which holds it: the workspace AI's call comes through the session egress, whose outward rule (`MACRO_OUTWARD_TOOLS`) shows the owner's card first in every turn, an API key's or agent's call waits in the workspace (`/app/approvals/{id}`), and a person's own OAuth client asks them before it calls. Chat and channel bots have no `PublishApp`. Every publish, a republish after an edit included, asks again. `PublishApp` has no `audience` or `invites` parameter and denies unknown fields, so a model asking for an invite audience gets an error rather than a public app. `ReadPublication` still reports a stored invite publication's audience and invites.

## Start here

- `src/domain/policy.rs`: what a publication may do.
- `src/domain/service.rs`: the use cases.
- `src/inbound/bridge.rs`: the runtime's only door.

## Scope

- Owns: publications, their sign-ins, and what visitors may do.
- Not here: the internal app runtime and per-viewer consent → `crates/workspace_apps`. Serving pages, Turnstile and the dispatcher → the `amalgament-publish` repository.

## Boundaries

- Depends on: `customer_domains` (`TeamHosts`), `workspace_apps` ports and types, `workspace_query`, `entity_access` receipts, `rate_limit`, `ses_client`, `webhook_signature`.
- Used by: `document_storage_service` (routes and bridge), `ai_tools` (tools, with `NoVisitors` for every visitor-side port).

## Checks

- `cargo test -p app_publishing --all-features` (the repository tests need the migrated database).

## Configuration

- DSS: `PUBLISHED_APPS_BRIDGE_SECRET` and `PUBLISHED_APPS_EMAIL_FROM`. Publishing is on only when both are set; off, owners get "not available yet" and every link answers "not published". The service's role needs `ses:SendEmail` for the sender.
- On the Amalgament single host these come from the settings block `published_apps` (`infra/amalgament/env/generate.py`, off unless `enabled` is true), and the edge routes the runtime's unprefixed `/published-apps/v1/bridge` to DSS (`infra/amalgament/Caddyfile`).
- AI tool hosts: `PUBLISHED_APPS_ENABLED=true`.
- Links are `https://<business primary hostname>/a/<slug>` (`crates/customer_domains`), and each page the pinned manifest's `pages` declares is `/a/<slug>/<path>`. The business's site (`PublishApp.home`, at most one per business; the unique index `app_publications_one_home_per_team`) is also served at the root of every live hostname (`/`, `/contact`): the runtime asks the bridge's `site` action (`Publishing::site`, `TeamHosts::team_of` for a root address) which publication serves an address and that page's title before it serves the shell. Search engines index a publication only when `indexed` (`PublishApp.indexed`, unset meaning on for the business's site and off for anything else) and it is public with a live hostname, and then only the pages the manifest declares: `SitePage` carries the page's description, its canonical address on the primary hostname and the site's sitemap addresses, from which the runtime drops `noindex` and answers `/sitemap.xml` and `/robots.txt`. Everything else keeps `noindex`. There is no Amalgament apps domain: an app can't be published until its business has a live hostname, and a link opened on any hostname that isn't one of the business's live ones reads as not published.

## Gotchas

- `manifest_rights` destructures `AppManifest` with no rest pattern on purpose. A new manifest right breaks this crate's build until someone decides what a published app does with it. Never add `..` to make it compile.
- Manifest mapping: `downloads`, `print`, `clipboard` don't block publishing, but visitors don't get them: the published runtime does not offer download, print or copyText, so those calls reject with code `not_available`, and the card and `visitorNote` tell the owner. Never tell an owner visitors get them until the runtime offers them; `create_documents` and `files` are `WithheldRight`s and block publishing (files wait for an owner-marked-public read path); `image_hosts` publish (the policy still refuses them for an invite audience that runs queries, which `publish` no longer reaches); `cells` is not a right and is carried as is. `PublishedPage.image_hosts` carries the pinned version's declared hosts (checked again with `image_host_allowed`), and the runtime adds exactly those as `https://` sources to the frame's and the app's `img-src` (`sites/published-apps` in `amalgament-publish`).
- A published app never uses workspace AI or credits (owner decision 2026-11-19). `Permit::AiOnOwnKey` is the only AI permit, and every launch publication is AI off because no key store exists yet.
- Never publish `rows/read` or row updates: the visitor controls the page.
- `start_sign_in` answers the same whether or not the address is invited, and a failed send answers like a sent one. Keep it that way.
- The bridge trusts the runtime's `turnstile: true`; the runtime is the only holder of the bridge secret.

- Routes here that reach people outside the workspace refuse every caller but a person in their own session or an internal service acting for them (`UserOrInternalAuthorization::may_reach_outside`, owner decision 2026-11-25): agent code, an agent's or routine's credential, a user API key or API token.
