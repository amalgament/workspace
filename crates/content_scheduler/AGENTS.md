# content_scheduler

## What it is

The Content app's backend: social posts planned for a person's connected
accounts (Composio), each approved by its owner before it goes out, then sent
at its time. Behind the web flag `enable-content-scheduler`.

## How it works

- People (`/content` routes) and the AI (`content_toolset`) create, edit,
  cancel and retry posts through `ContentScheduler`. Nothing there sends.
- `PostScheduler::round` runs every 15 s in `agent_harness_service`
  (`inbound::ticker`). It asks each owner for approval on a held action
  (`PostApprovals`, a card at `/app/approvals/{id}`), sends due approved posts
  through `SocialActions`, and fails stalled or unapproved ones.
- An approval is bound to the post's terms (`ScheduledPost::approval_terms`)
  and used up by the answer that sends it; any edit asks again. Right before
  asking, the scheduler binds each delivery's connected account
  (`connection_id`) and each media file's version (`MediaRef::version_id`);
  a send goes only through that account and with that version, else the
  delivery is `needs_approval`.
- Everything is behind the owner's `enable-content-scheduler` PostHog flag
  (`domain::gate`): routes and tools refuse, the tools are hidden
  (`ai_toolset::hidden`), and the ticker reads the flag fresh before asking
  and before sending. No gate installed (no `POSTHOG_API_KEY`): off.

## Start here

- `src/domain/platforms.rs`: the per-platform table (Composio toolkit,
  actions, limits) and the builders that turn a post into Composio calls.
- `src/domain/scheduler.rs`: the send rules; `src/domain/service.rs`: the use
  cases.

## Boundaries

- Depends on: `pipedream_mcp` ports (connection store, `ConnectedAppProxy`),
  `ai_toolset::outside` (the outside-action meter).
- Used by: `ai_tools` (tools), `agent_harness_service` (routes, the ticker,
  `content_posts.rs`: the held-action and document-media adapters).
- Owns the `scheduled_post` table.

## Recipes

- Add a platform: a `Platform` variant, a `PLATFORMS` row, a branch in
  `steps`, its `platforms/test.rs` case; the web client's `SocialPlatform`.

## Checks

- `cargo test -p content_scheduler --all-features` (`SQLX_OFFLINE` unset)

## Gotchas

- Never retry a delivery on its own: a timeout may have posted. A delivery
  is stored as `sending` before its call; a lost answer or a stopped sender
  makes it `unknown`. Only the person retries (`retry`): failed and
  needs-approval deliveries go again, unknown ones only with
  `checkedPlatform` (they checked the platform). Composio's
  `tools/execute` has no idempotency key.
- Delivery errors are a category and our own message; never store or show
  a provider's text, and redact URLs in logs (`domain::redact`).
- A held action's expiry is the post's time plus `APPROVAL_GRACE`
  (`held_approvals::HeldActions::admit_until`), not the usual 30 minutes.
- Media URLs are minted at send time (they expire); YouTube, X media and
  LinkedIn images need Composio file uploads and are refused for now.
