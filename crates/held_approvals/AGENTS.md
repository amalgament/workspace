# held_approvals

## What it is

Part of agent approvals: an action an agent asked to run that waits for the
person's own click in the workspace, for callers that cannot ask mid-call
(public MCP). Single use, expiring, bound to the person, the tool, the call's
canonical arguments and a caller binding (a delete's exact rows).

## Start here

- `src/domain/service.rs`: `HeldActions::admit` (hold, or answer a repeated
  call: run once if approved), `admit_until` (the same, for a call that runs
  at a set time: the hold stays open until then), `decide`, `get`.
- `src/domain/model.rs`: `fingerprint` (SHA-256 over tool, sorted-key JSON
  of arguments and binding).
- `src/outbound/pg_held_actions.rs`: table `held_action`; every change is one
  conditional `UPDATE`, so a claim succeeds once across replicas. One active
  hold (pending, approved or declined) per person and fingerprint, by the
  unique index `held_action_active_idx`: `insert` marks ran-out holds of the
  call `expired` and answers a concurrent identical call with the hold
  already there, so approving can never run one call twice.

## Boundaries

- Used by: `agent_harness_service::public_mcp::held_deletes` (MCP deletes)
  and `agent_harness_service::outward_holds` (a routine's or app's outward
  call, an unattended agent session's carded native call, bound to its
  session, and each scheduled social post through `content_posts.rs`), which
  decides every hold on the `/held-actions/{id}` routes behind
  the web page `/app/approvals/{id}`.
  Outward actions without a session can hold through the same interface.
- Knows nothing of MCP, SQL or notifications.

## Checks

- `cargo test -p held_approvals`

## Gotchas

- Queries are `sqlx::query!` / `query_as!` into `HeldRow`; their `.sqlx` entries are at the workspace root.
- Deciding is for the person's own signed-in session only; the route checks
  that (`is_human_session`, `is_program_run`), not this crate.
