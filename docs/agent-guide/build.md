# Building tools from chat

A person describes what they want to run ("track client onboarding with an
intake form, email me overdue ones every Monday, and show a dashboard") and
the agent proposes one **build plan** on a review card. Approving it creates
everything the plan lists, linked together; nothing is written before that.

## Starting a build

- Drive's **New → Build something** (outside folders, behind the
  `enable-dashboards` flag) opens a dialog with a text box and the five
  blueprints: client onboarding, sales pipeline review, weekly team report,
  support request intake, inventory and orders. Picking a blueprint fills the
  box with its prompt; **Plan it** opens a new agent session and sends
  "Build this for me: ..." at once.
- Typing a request straight into any agent session works the same way.

## The plan card

- The agent calls `ListBuildBlueprints`, adapts the closest blueprint, and
  presents it with `PresentReview` (kind `build`, one draft: the plan). The
  harness validates the plan before saving it; a bad link or column comes
  back to the agent with the item and what to change.
- The card lists each item with its icon and plain lines: a database's
  columns and options, what a form asks and which database it fills, a
  dashboard's widgets and the databases it reads, a routine's schedule in
  words ("Every Monday at 9:00 (America/New_York)"), what it reads and what
  it does. An app page names the databases it shows and the column its
  board is grouped by.
- **Build N items** approves it; **Dismiss** creates nothing. Saying "yes" in
  chat makes the agent approve it with `DecideReview`. Changes are asked for
  in chat; the agent presents a new plan.

## After approval

- The harness writes databases first, then forms (bound to the new table,
  created closed and private), dashboards (widgets query the new table
  through `workspace_query`, team-shared when the person has a team), and
  routines (cron, run as the session's agent, instructions naming the
  databases' ids), then app pages. An app page becomes an app (see
  [apps.md](apps.md)) over its databases: each database with a single-select
  column (the plan's `boardBy`, else its first one) shows as a board with a
  lane per option and a picker on each card that moves it; one without shows
  its latest 50 rows. Each database gets an Add box that writes its title
  column (and the first lane). The app is private, reads through its own
  named queries and writes through the bridge, as the viewer. The agent can
  change it afterwards with `EditApp`. Each item is reported as created, not
  created (with the reason) or skipped (its database failed).
- The card then shows "Everything was built." or how many were, with each
  created item linked; clicking opens it in a split (Shift for a new one).
- An interrupted build shows that some items may exist; the review is never
  replayed automatically.

## Checks

- Plan rules, every blueprint, and an app page saved through the apps
  service on a scratch database: `cargo test -p ai_tools build_plan::`
  (`DATABASE_URL` set, `SQLX_OFFLINE` unset).
- The card's wording: `bunx vitest run src/features/agent-reviews/core/build-plan.test.ts`.
