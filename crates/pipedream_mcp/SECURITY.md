# Shared connections: trust model

A person who connected an app (the owner) may let their team, or chosen
members of it (grantees), use that connection through their AI. This note
says what is trusted, what is checked, and where.

## Identities

- Composio knows each person by `composio_user_id` (a SHA-256 of the Macro
  user id). A call through a share runs on the **owner's** Composio identity
  and the connection's account id: the toolset opens the owner's MCP session
  (`ComposioClient::session_url` with the owner's record), and the Phase hook
  hands callers the owner's `PipedreamConnection` for `execute_tool` / proxy.
  The grantee's identity never reaches Composio
  (`outbound/composio/actions/test.rs`).
- The grantee is always the caller at our side: `RequestContext::user_id`
  in chat and structured completion, the hosts that load connected-app
  tools through `mcp_select::McpToolSelector::user_toolset`. The public MCP
  serves no connected-app tools in this version; a host that adds them goes
  through the same selector (or `authorize_connection_use`) and gets the same
  gate.
  Metering (`MeteredConnectors`) and the do-not-contact gate read that id, so
  a shared call is charged to the grantee's team exactly like their own call,
  never to the owner.

## Rules, and where they are enforced

All rules live in `domain/service/sharing.rs`; the store only reads and
writes rows.

| Rule | Enforced by |
| --- | --- |
| Only the owner shares or revokes | `share_connection` loads the caller's own connection; `revoke_share` matches `owner_id`. HTTP routes take the owner from the session, never the body. |
| Sharing and revoking are consent | `POST`/`DELETE /pipedream/mcp/connections/shares` refuse anything but a person in their own session (no agent, API or MCP token, code run). |
| Grantees are on the owner's team | Checked when sharing and again on every call: the share's `team_id` must equal both people's current team. Leaving or switching team ends it. |
| Support neither gives nor receives | A seat row (`amalgament_staff_seat`) or the platform answering the membership as support (`SupportRoles`, the auth service's `/internal/amalgament/role/support-check`, cached 60 s, errors never cached) counts. Checked when sharing and on every call; when the platform cannot answer, sharing and use are refused (fail closed). |
| Share limits | `authorize_connection_use` counts non-refused uses: 30 a minute through one share, and across all shares of one connection (owner, app, account: the owner's provider quota is per connection, so a team share plus member shares never multiplies it) 60 a minute, 1,000 a UTC day, and 100 a day to actions not marked read-only (`sharing::limits`, unmeasured starting values). Refused with "This shared connection has reached its limit for now." The owner's own calls are never limited. Checked in the share gate, which every shared call passes before the outside-action meter could charge it (a refused call is never charged), whether or not the meter is on. Concurrent calls can overshoot a limit by a few. |
| `read_only` runs only read-only actions | `authorize_connection_use` asks `ActionMetadata::read_only`: Composio's tool tags (`readOnlyHint` and not `destructiveHint`, `GET /tools/{slug}`, toolkit must match). Unknown, an error, or Pipedream counts as a write and is refused. |
| The grantee's own connection wins by default | `shared_with` drops apps the grantee connected; `mcp_select::select_shared` drops providers they hold natively or under another alias. A host that lets the person choose the account (public MCP's `account`, from `usable_connections`) may run a share of an app they also connected; `authorize_connection_use` applies every other rule to it (owner decision 2026-11-20). |
| Revocation is immediate | Every call re-runs `authorize_connection_use` (no cache of the decision). The toolset's MCP session stays open, but no call reaches it without passing the gate. |
| Disconnecting ends grants | `connection_shares` has a foreign key to `pipedream_mcp_connections` with `ON DELETE CASCADE`; a reconnect to another account leaves the grant inert (`account_id` must match). |

## Routine drafts in a teammate's mailbox

A member may let team routines create drafts in their own mailbox
(`routine_drafts` grant: "Let team routines create drafts in your Outlook?
They can't send."), for the whole team's routines or one member's, and for
every routine or one (`routine_id`). It is one more row in
`connection_shares`, beside any grant for people, and reaches no one's AI:
`usable_shares` skips it, so chat, sessions and the public MCP never see it.

| Rule | Enforced by |
| --- | --- |
| Only a routine's run asks | `POST /pipedream/mcp/routine-drafts` refuses a credential that does not sign a `routine_id`; the routine's owner is the caller. The routine is looked up on every call (`RoutineOwners`, the host's routines store): it must exist and belong to the caller, so a deleted routine or another owner's routine id is refused, and a one-routine grant matches only that routine. Without a store every draft is refused. A dry run or a run that sends nothing is refused by its scope (`agent_correlation::scope`, the route is listed as reaching someone else). |
| Only drafts, never a send | `sharing::drafts` is a closed list of draft actions per app (Outlook, Gmail); anything else, and any action named with a send word, is refused before anything is loaded or sent. |
| The member's OK, given by them | The grant is made like any share: only the connection's owner, in their own session, through `POST /pipedream/mcp/connections/shares`; revoking ends it on the next call. |
| Same team, no support seats | `authorize_routine_draft` checks both people's current team against the grant's, and refuses a support seat on either side (fail closed). |
| The account it was given for | The connection must be enabled and on the grant's account. |
| Limits and audit | The call counts against the connection's share limits as a write, and is recorded `pending` (grantee: the routine's owner) before it is sent; the member sees it under "Used by". The routine's owner is charged on the outside-action meter. |

## Audit

`connection_share_uses` records every call through a share: owner, app,
grantee, the provider action (tool slug), whether it is marked read-only,
outcome (`pending`, `ok`, `error`, `refused`) and time. Never arguments or
results. Rows survive revocation and disconnection (no foreign key to the
grant); they go with either user, and the agent harness deletes rows older
than 30 days every six hours (`prune_share_uses`). The owner reads them per
connection (`/connections/share-uses`), the grantee their own
(`/shared-with-me/uses`).

- A call through a **write** (`read_write`) share is recorded `pending`
  before it is sent; if that row cannot be written the call is refused and
  nothing is sent. Its outcome replaces `pending` after; a failure there
  leaves it `pending` (it still counts toward the limits).
- A call through a **view-only** share, and every refusal, is recorded
  best effort after the fact: a failure is logged at error level and does
  not fail the call.
- Logs and traces of a toolset name the person it was built for (the
  grantee), never an owner.

## Known limits

- The read-only decision trusts Composio's tool tags. A tool Composio
  mis-tags as read-only would run under a view-only share.
- Imports, agent sessions (`agent_egress`) and Granola sync use only the
  person's own connections; shares reach chat's connected-app tools only.
- When several teammates share the same app, the earliest share is used.
