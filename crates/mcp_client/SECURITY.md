# Shared custom MCP servers: trust model

A person who added a custom MCP server (the owner) may let their team, or
chosen members of it (grantees), use that server through their AI. This note
says what is trusted, what is checked, and where. It is the connected-app
model (`crates/pipedream_mcp/SECURITY.md`) applied to a server added by URL;
the modes, grantees, outcomes and limits are the same types and numbers.

## Identities and the token

- A call through a share runs with the **owner's** stored token for the
  server. The token leaves the owner's row in two places only, both inside
  the backend: the chat toolset's own connection to the server
  (`McpServerRecord::connect`, opened in `McpToolSet::with_shared`), and the
  session proxy's stamp (`agent_egress`'s `upstream_for`, used by its
  `SharedMcpServers` adapter). A grantee, their model and their sandbox get
  tool names, schemas and results; never the token.
- A grantee is never shown the server's URL either (some servers carry a
  key in it). They name a shared server by `SharedServerKey`: the id of the
  grant that reaches them (random, UUIDv7), derived from nothing about the
  server, so it cannot be used to test guesses of a secret URL (Security review,
  2026-11-25; it was an unkeyed digest of the owner and URL). It resolves
  only through a live share reaching the caller, and sharing again gives a
  new key.
- The grantee is always the caller at our side: `RequestContext::user_id`
  in chat, the actor a session tool call selected in the proxy. The
  do-not-contact gate reads that id, as for the grantee's own servers.

## Rules, and where they are enforced

All rules live in `domain/service/sharing.rs`; the store only reads and
writes rows. `authorize_server_use` is the one per-call decision.

| Rule | Enforced by |
| --- | --- |
| Only the owner shares or revokes | `share_server` loads the caller's own server row; `revoke_share` matches `owner_id`. Routes and tools take the owner from the session or request context, never from an argument. |
| Sharing over HTTP is consent | `POST`/`DELETE /mcp/servers/shares` refuse anything but a person in their own session (no agent, API or MCP token, code run). The `ShareMcpServer` tool acts for the owner only and refuses a run nobody is present for. Presence is not approval: in agent sessions it is a user tool, made only once the person approves the exact call, and the approval gate always asks for it (`agent_egress` `always_asks`, never remembered); in chat and over public MCP it only answers the Settings page (`ShareMcpServerByLink`) and shares nothing. `UnshareMcpServer` only takes access away. |
| Grantees are on the owner's team | Checked when sharing and again on every call: the share's `team_id` must equal both people's current team. Either one leaving or switching team ends it. |
| Support neither gives nor receives | A seat row (`amalgament_staff_seat`) or the platform answering the membership as support (`SupportRoles`). Checked when sharing and on every call; when the platform cannot answer, sharing and use are refused. |
| A share runs only while its grantee is present | `authorize_server_use` refuses a call that is not attended: background chat work, a routine's session, a session turn no person prompted, and a turn somebody else prompted (the proxy passes "present" only when the selected actor is the person who prompted the turn, and the session's own record must agree). Connected-app shares do not reach sessions or routines at all; this is the same outcome, as a refusal. The owner's own routines and sessions use the server as before: that is the owner's use, not a share. |
| `read_only` runs only tools the server marks read-only | `marked_read_only`: `readOnlyHint` true and `destructiveHint` not true. No annotation, or one that cannot be read, counts as a write. |
| Share limits | The connected-app limits (`pipedream_mcp`'s `sharing::limits`): 30 a minute through one share, and across all shares of one server 60 a minute, 1,000 a UTC day, and 100 a day to tools not marked read-only. Reserved atomically with the pending use row (`reserve_use`). The owner's own calls are never limited. |
| A shared server cannot shadow anything | Its tools are listed under `shared_<name>_<key prefix>`, registered after the grantee's own servers (the first to claim a name keeps it), and marked shared on the registration itself, never by parsing a name. Sessions reach it on its own proxy route (`/mcp-shared/{key}`). Native tools have no `mcp__` prefix. |
| Revocation is immediate | Every call re-runs `authorize_server_use` (no cache of the decision). An open connection stays open, but no call reaches it without passing the gate. |
| Removing or turning off the server ends grants | `mcp_server_shares` has a foreign key to `mcp_servers` with `ON DELETE CASCADE`; `PgServerRepo::save` revokes live grants in the same transaction when a server is saved disabled, and the gate skips a disabled server. |

## Audit

`mcp_server_share_uses` records every call through a share: owner, server,
grantee, the tool, whether the server marks it read-only, outcome
(`pending`, `ok`, `error`, `refused`) and time. Never arguments or results.
Every allowed call is recorded `pending` before it is sent; if that row
cannot be written the call is refused. Refusals are recorded best effort.
Rows survive revocation and removal of the server, go with either user, and
the agent harness deletes rows older than 30 days every six hours. The owner
reads them per server (`/mcp/servers/share-uses`), the grantee their own
(`/mcp/servers/shared-with-me/uses`).

## Known limits

- View only trusts the server's own annotations. The server is not ours: a
  tool it marks read-only that in fact writes would run under a view-only
  share. The owner is told this where they share.
- The owner re-authorizing the server to a different account keeps its
  shares: they follow the server row (owner and URL), not an account.
- Stored tokens are encrypted with a key the service holds
  (`outbound/pg_server_repo.rs`), not KMS, against rule CS-72. This predates
  sharing; sharing widens who can cause a stored token to be used, which
  makes fixing it more important.
- In a session, a view-only decision lists the server's tools on every call
  to read the annotation (one more round trip on the pooled connection).
- A grantee who hides a server stops loading it; hiding is a preference,
  not a control, and the gate does not check it.
