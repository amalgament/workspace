# macro_db_client

## What it is

Belongs to shared infrastructure: the database client crate for MacroDB
(Postgres), owning its migrations and most of the compile-time-checked
queries used across Rust services.

## Start here

- `src/lib.rs`: the module list — one module per table/feature area
  (`user.rs`, `document.rs`, `organization.rs`, `team/`, `item_access/`, ...).
- `migrations/`: MacroDB's SQLx-generated migrations, 500+
  files; the only place MacroDB schema changes are made.
- `tests/`: cross-table integration tests (e.g. `add_forms.rs`).

## Scope

- Owns: MacroDB's schema (`migrations/`) and the `sqlx::query!` call sites for
  the tables listed in `src/lib.rs`.
- Not here: domain logic, authorization decisions, or caching built on top of
  these queries — those live in the owning domain crate/service that calls in.

`activity_events.agent_verb` is nullable so older writers and historical rows remain valid during a rolling deploy.

`agent_session_notification` is an additive leased outbox owned by
`agent_session`. Review adapters use its transaction-aware producer port;
notification frames have their own log direction. Session deletion cascades
outbox rows, and migrations retain compatibility with prior table writers.

The agent-session notification migration backfills legacy review outcomes and
bridges old-producer writes during rollout; keep that bridge until legacy
review producers have retired. Encode empty legacy item lists as JSON arrays so
the typed notification reader can decode them.

The `agent_session.turn_state` constraint includes `failed` for terminal turn
errors; extend it additively before services begin writing new turn states.
Install widened checks as `NOT VALID` and validate in a separate migration so
the scan does not retain the replacement migration's exclusive table lock.

Entity appearance is nullable JSON on each owning entity table (including routine
template snapshots); appearance-only writes preserve content timestamps. Document
lists and content save responses retain the stored appearance alongside ordinary metadata.

## Boundaries

- Depends on: `entity_access_db_utils`, `entity_registry_db_utils`,
  `models_permissions`, `models_entity_access_management`, `model`, `model-entity`.
- Used by: most Rust services and several domain crates (e.g. `documents`,
  `ai_tools`, `authentication_service`, `email_service`); a query here is
  widely shared — check callers before changing a function's signature.

## Recipes

- Add a column or table: `sqlx migrate add --source crates/macro_db_client/migrations <name>`
  → edit the generated SQL file(s) → the module in `src/<area>.rs`
  (or `src/<area>/`) → `nix develop --command just prepare_db`.
- Add a query to an existing table: the module in `src/<area>.rs` → its tests
  → `nix develop --command just prepare_db` if cache metadata is missing.
- Add a new owned area: `src/<area>.rs` → `pub mod <area>;` in `src/lib.rs` →
  gate it behind a Cargo feature in `Cargo.toml` only if it's optional (see
  `account_merge_request`, `team`).

- Composed-memory tables and refresh leases are owned by `crates/memory`; migrations leave legacy memory rows intact.

## Checks

- `cargo test -p macro_db_client` (`SQLX_OFFLINE` unset; requires local MacroDB
  — `just setup_macrodb`).
- After schema or query changes: `nix develop --command just prepare_db` from
  the repo root, then commit the regenerated root `.sqlx/`.

`agent_external_replies` stores external runtime reply destinations and outcomes;
its queries and recovery policy belong to `agent_harness`. Its creation time is
stable across retries, and `announced` records successful pending-message posts.
The additive migrations are compatible with older service binaries; session
deletion cascades its rows.

`agent_preview_*` stores preview-specific ownership, credential hashes and
watchers; its queries and policy belong to `agent_preview`. Leases have a bounded
TTL, deletion cascades credentials, and sweepers reclaim expired watchers and
unreferenced replicas. These additive tables do not change agent-session claims.

`password_import_activity` stores only per-batch source format and counts; its
team foreign key cascades, and the passwords repository includes it in retained
data checks and explicit vault purge. It does not depend on a successful item.

## Gotchas

- `macro_user_links` has a constraint trigger (`macro_user_links_same_team`,
  migration `20261119181809`) refusing a new or updated edge between users on
  two different teams, or onto a promoted shared mailbox whose other delegates
  are on another team. Users on no team pass, and rows older than the migration
  are never re-checked. `macro_users_share_team(actor, other)` is the stricter
  rule the inbox connect flows use. Fixtures that delegate across `team_user`
  rows must put both users on one team.
- `document_email` has a statement-level `AFTER DELETE` trigger
  (`document_email_release`, migration `20261116200143`) that queues each
  document a statement unlinks in `released_email_attachment_documents`, even
  one still linked elsewhere or already in the Trash, and notifies
  `email_attachment_documents_released`;
  document storage drains it. A document already queued is updated, not
  skipped, so its row stays locked until the deleting transaction commits. It
  fires once per outer statement, cascades included. Write a moved link before
  deleting the old one. `tests/released_email_attachment_documents.rs` covers it.
- `crm_email_rule_*` and `crm_email_policy_audit` hold private member/mailbox
  policy history. Selected consent uses its own grant bit and exact revision FK;
  legacy-write/version triggers and mailbox revocation must survive rollbacks.
  The eligibility function migration rejects preexisting selected rows because
  old inline readers remain during deployment. Keep selected activation absent
  until the scalar function, ingestion and Team reader are compatible.
  Keep applied migration files immutable and add forward corrections instead.

- `crm_email_consent.consent_incarnation` is nullable for legacy writers;
  server UUIDv7 initialization preserves existing consent, and an initialized
  identity cannot be cleared or changed. New policy envelopes carry both that
  identity and `policy_version`; null outbox generation fields mean legacy work.
  Keep mailbox/membership cascades and the bounded source-event reverse indexes
  on rule tables. Interrupted concurrent builds of `crm_email_rule_contacts_source`
  or `crm_email_rule_companies_source` require inspecting and dropping only the
  invalid index before retrying the unapplied migration.

- `user::get_user_name::get_user_names_with_email` is shared by authentication and bounded contact-directory enrichment; preserve viewer-only address-book fallback and keep its IDs/names off tracing spans.
- `contacts_connections` keeps its raw forward/reverse paging indexes; upstream migration `20261101055556` owns `idx_contacts_connections_user2_user1`, so do not add a duplicate branch migration. Migrations `20261105044718` and `20261105044750` add `(raw viewer, lower(peer COLLATE "C"))` point-lookup indexes with a strict peer `macro|` prefix predicate. They preserve stored rows, edge constraints and cursor order; bounded directory reads belong to `crates/contacts`. Apply both before new readers, with a short session `lock_timeout` (for SQLx CLI, e.g. `PGOPTIONS='-c lock_timeout=5s'`). An interrupted concurrent build must be inspected/repaired before retrying; these migrations do not hide an existing invalid index with `IF NOT EXISTS`.

- `item_access::get_accessible_items::get_user_accessible_items` (cached 10 s)
  and `call_record::get::get_accessible_call_ids` (uncached) share one run of
  their queries between concurrent identical callers through `single_flight`.
  The unit tests compile with the cache off; `tests/coalesced_access_lookups.rs`
  covers the cached path and needs its own user ids per test.
- `get_user_accessible_items` counts the caller's document grants first, up to
  `DOCUMENT_GRANTS_LOOKED_UP_BY_ID`. At or under it, `documents_by_grant.sql`
  looks each granted document up by id behind `OFFSET 0` fences; above it the
  planner chooses. Left alone, the planner scans every live document for a
  caller with many small sources, because it estimates each at the table's
  average grant count. Keep the fences, and re-measure both paths on a
  production-size seed before changing the limit.
- `recents::deleted` (the Trash list) pages by `("deletedAt", id)` through the
  partial trash indexes on `Document`, `Chat` and `Project`. A folder trash or
  batch move gives thousands of items one `"deletedAt"`, so the id tiebreak must
  stay in those indexes, and the list must not read without a page limit.
- `get_accessible_call_ids` (`call_record/get/accessible_call_ids.sql`) reads
  the caller's call grants by source and looks each granted call up by id;
  link shares cost one `SharePermission` probe per channel call, since a public
  call has no grant to start from. Never check a call's grants against the
  caller's sources row by row: that compares every grant with every source
  and took seconds for callers in thousands of channels.
- Migrations deploy before service code: never drop a column/table in the
  same PR that removes its last usage (see `docs/development/database.md`).
- `call_participants.client` defaults to `person` for older call writers;
  programmatic joins set `agent` or `api_key` after recording attendance.
- Never hand-edit `.sqlx/query-*.json` or invent a migration timestamp.
- Keep concurrent index migrations to one statement with `-- no-transaction`;
  build replacement indexes before dropping old constraints, and validate large
  table checks in a later transaction. See the Outlook rollout notes in
  `docs/design/outlook-email-support.md` for failure recovery and deployment order.
- Quote and alias camelCase columns to Rust field names
  (`SELECT "userId" AS user_id`); don't guess spelling — check `migrations/`.
- Saved-view sharing uses current team membership and chronological owner/team indexes.
  Deploy additive revision and team-share columns before service changes. Keep permanent
  `saved_view_tombstone` IDs and the deletion trigger to prevent delayed creates
  from resurrecting deleted definitions. Use a fresh disposable database when
  checking replacement branch migrations. `saved_view_position` holds each
  viewer's personal order and cascades with both the view and the user.

- External chats (`external_chat*` tables: chats, people, messages, attachments, reactions, poll votes, read state) are provider-neutral; WhatsApp keeps its account, pairing, roster, chat list, membership, alias, observation, receipt and send tables (`whatsapp_*`). Domain queries live in `external_chat` (generic tables) and `whatsapp_linked` (`whatsapp_*` tables and ingest).

## Related

- Rules: `.agents/rules/rust/db.md`, `.agents/rules/rust/architecture.md` ·
  Docs: `docs/development/database.md` · Skill: `dump-schema`

Email send migrations add `email_messages.draft_generation` and attempt handle/inbox
fences. Deploy the additive migrations and all generation-aware writers before
enabling the independent email outbox; old writers do not enforce these fences.

`preserve_deleted_email_send_delivery` defers active-send deletion before compacting
content. Bypass retention for inboxes marked `deleting_at` and direct inbox
cascades; other parent cascades must not destroy unresolved delivery state. Deferred markers retain provider identity and
draft generation so Undo/resend cannot inherit an old deletion.

The import ledger accepts Jira Cloud sources with `jira_issue`, `jira_project`
and `jira_epic` kinds, the CRM sources (`hubspot`, `pipedrive`, `attio`,
`salesforce`, `close`, `gohighlevel`) with `crm_pipeline`, `crm_company`, `crm_contact` and
`crm_deal` (CRM sources have no team-claim index), and task-tool sources
(asana, trello, clickup, github, todoist, monday) with the shared `task` and
`task_group` kinds and their own team-claim index. Jira has its own concurrent partial team-claim index; source
and kind constraints expand without rewriting existing rows and validate separately. The `import_entity` source and kind checks also admit `composio:<toolkit>`
sources with kind `mapped_record` (the union shared by `gohighlevel_import_source`
and `mapped_imports`, so either order keeps both).

`crm_pipeline_stage_requirements` stores pipeline-owned rules keyed by stage
column, option and required column IDs. Foreign-key cascades remove rules when
any referenced stage, field or pipeline is explicitly deleted; renames preserve them.

`connection_intents` holds connects and disconnects a tool asked a person
to finish (single use, short-lived, per person, cascading with the user),
and `pipedream_mcp_connections.purpose` whether a connection is kept or
connected once to import; their queries belong to `pipedream_mcp`
(`outbound/pg_connection_repo/intents.rs`).

`connection_shares` holds grants on a connection to the owner's team or
one member of it (deleted with the connection, the team, or either user;
revoked rows kept), and `connection_share_uses` each use through one (no
arguments or results, kept 30 days after the grant ends, removed with either user;
pruned by the agent harness);
their queries belong to `pipedream_mcp` (`outbound/pg_connection_repo/sharing.rs`).

`custom_connections` holds a team's logins to outside REST APIs (one API
host, an optional separate OAuth `token_host`, login kind, plain settings,
the login sealed in `secrets`); deleted with the team. A trigger
un-confirms a row whose `token_host` changes and clears its `secrets`
(bumping `secret_version`), so a login is never sent to a new sign-in host. `custom_connection_calls` counts each connection's calls per UTC
minute for its rate limit (old windows pruned on the next call, rows go with
the connection). Their queries belong to `custom_connections`.

`connected_app_provider_accounts` records the provider account (a HighLevel
location id, never a credential) a connected app's grant is scoped to; its
queries belong to `pipedream_mcp` and it is removed with the connection.

`import_crm_read_page` keeps the pages of an unfinished CRM read (provider
records) so it resumes, and `import_crm_read` names the one read that may add
to them; their queries belong to `import` (`outbound/pg_crm_checkpoints.rs`).
A finished read deletes its pages, the import sweeper deletes any over a day
old (`created_at` index), disconnecting the app deletes them, and they go
with their user.

Imports through a mapping record rows under `composio:<toolkit>` sources
with kind `mapped_record` and initiator `mapping`; `import_mapped_run` holds
each proposed mapping (its `plan` immutable, by trigger), its approval and
the copier's cursors. `database_webhook_rows_daily` counts each
database's webhook rows per UTC day for its daily cap (queries in
`database_webhooks`). `import_calls_daily` counts each person's import
calls, spend (micro-dollars) and run starts per app and UTC day,
`import_org_spend_daily` an organization's (team's, or teamless person's)
spend per day, `import_free_spend` a never-purchased organization's
lifetime free spend, `import_purchased_accounts` the accounts the platform
said purchased, `import_limit_trips` and `import_all_orgs_trips` the
internal limits that tripped, and `import_run.spent_micros` the current
run's spend (queries in `import`, `pg_import_repo/calls.rs`).
`20261111004245_import_calls_and_run_ceiling` renames
`import_mapped_calls_daily`, which `20261110170300_mapped_import_daily_calls`
creates: unlike the source-check unions above, these two only run in that
order, so the mapped-import migrations must land first.

`worker_webhooks` holds each worker's inbound webhook (token SHA-256 only,
one live row per worker, deleted with the worker, its team or its creator);
its queries belong to `workspace_workers` (`outbound/pg_webhook_repo.rs`).
`worker_runs.trigger` admits `webhook`, widened `NOT VALID` and validated in
the next migration.
`worker_webhook_deliveries` keeps each call a webhook took, as received
(raw body within 256 KiB, its SHA-256, the idempotency key and what came
of it); a partial unique index on the claiming row makes a repeat conflict
atomically. Rows go with the webhook, worker or team, and the workers
sweeper deletes them after 7 days.
`scheduled_post` holds the Content app's social posts (content and
deliveries as JSON, approval state, revision); deleted with its user; its
queries belong to `content_scheduler` (`outbound/pg_post_repo.rs`).
`ai_gateway_catalog` is the reviewed allowlist and per-model rates for
Vercel AI Gateway (operator data, no refresh); routes are read by
`ai_model_catalog` (`pg_gateway_catalog.rs`) and prices by `ai_usage`.

`mcp_server_shares` holds grants on a custom MCP server to the owner's
team or one member of it (deleted with the server, the team, or the grantee;
revoked rows kept), `mcp_server_share_uses` each use through one (no
arguments or results, kept 30 days, removed with either user; pruned by the
agent harness), and `mcp_server_share_hidden` the shared servers a grantee
hid for themselves; their queries belong to `mcp_client`
(`outbound/pg_server_repo/sharing.rs`).

`site_captures`, `site_capture_pages`, `site_browser_days`,
`site_browser_reservations`, `site_browser_use`,
`site_ownership_tokens` and `site_ownership_checks` hold captures of sites a
business controls (report, rendered documents, scaled screenshots), the
browser time reserved per day and used per render, the DNS TXT tokens and
every ownership check; all go
with the team. Their queries belong to `site_capture`
(`outbound/pg_store.rs`). There is no purge yet.

`mcp_oauth_*` tables hold the public MCP OAuth broker's state (registrations,
refresh token bindings, pending authorizations, issued codes); their queries and
expiry sweep belong to `mcp_auth_proxy`. Rows carry `expires_at` and have no
foreign keys; the broker deletes expired rows.

- Spam/Trash candidate indexes cover `email_messages(link_id, id)` only for the corresponding positive `mailbox_state` JSON containment predicate; keep query literals aligned with the partial-index predicates.
- If either concurrent folder-index migration is interrupted, inspect `pg_index.indisvalid` and drop only its invalid index before retrying; `CREATE INDEX IF NOT EXISTS` would silently preserve an unusable index.
- `document::get_all_documents::get_documents_to_delete` pages expired trash in `("deletedAt", id)` order through the partial `idx_document_deleted_at_id`, under a 10 s statement timeout; keep its `ORDER BY` and keyset comparison matching that index, or each page reads the whole Document table.

- `agent_correlation` owns invocation mappings; activity and scheduled-email correlation columns remain nullable for older writers. Build the activity correlation index concurrently, outside a transaction.
Hosted runtime enrollment generations are additive counters owned by
`hosted_runtimes`.

`password_item_entities`, `password_folders`, `password_activity`,
`password_write_intents`, `password_totp_enrollments`, `password_team_lifecycle`,
`password_totp_cleanup_candidates`, and `password_totp_cleanup_cursor` belong to
`passwords`. They store team-owned metadata, grants, audit correlation and retry
journals only; credential values and TOTP seeds remain in OpenBao. Preserve the
immutable creator, completed intents, deletion fences and retired enrollment
identities. Membership or account removal ends access without erasing team data.
Retain the team closure fence independently of metadata cascades; purge metadata
only after provider namespace erasure. Keep orphan-discovery candidates durable
with their cursor advance, and separate retry scheduling from TOTP quarantine.
If the concurrent `password_activity_agent_requests` build (migration
`20261116152529`) is interrupted, inspect `pg_index.indisvalid` and drop only its
invalid index before retrying.

- `activity_events.agent_session_id` is filled only by the `activity_events_agent_session_id` insert trigger from `agent_correlations`; keep it when changing that table or the activity insert.

`crm_email_thread_exclusions` stores one contributor's private thread exceptions;
its membership, mailbox and thread foreign keys cascade deletion. The CRM domain
owns writes and owner-only listing; `crm_email_thread_excluded` is the independent
veto used by the shared eligibility function and mirrored in set-based ingestion
and the inline Team reader, including selected contribution.
