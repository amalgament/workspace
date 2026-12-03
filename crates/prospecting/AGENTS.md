# prospecting

## What it is

The built-in Prospecting app: research lists of companies, local businesses
and people, found through treg's data providers on curated recipes, saved as
ordinary workspace databases, refreshed and enriched with work emails. Every
data call is paid from the workspace's prepaid credits at cost.

## How it works

- A request (tool or route) becomes a `Recipe`. `domain/recipes.rs` turns it
  into treg calls and the answers into rows; every call stays under
  `CALL_CEILING_MICROS`.
- `domain/service.rs` (`Prospecting`) opens a research run on
  `ai_billing::domain::research::ResearchFunding`, holds each call (or each
  batch of email lookups) at its worst case within `domain/limits.rs`, makes
  it, records what treg charged, and settles the run once at the end.
- Rows go into the list's database through `ListStore`
  (`outbound/pg_list_store.rs`): one database per list, owned by the person
  and shared with the team to edit; `prospecting_lists` keeps the registry
  (recipe, column ids, row count) and `prospecting_runs` the run history
  (each run's status and what it found). A run's charge is read from the
  billing ledger (`ResearchFunding::charged`), which settlement and
  recovery both write.
- A CRM send of a people list asks `Outlets::do_not_contact` first and leaves
  out held emails; a check that fails sends no one.

## Start here

- `src/domain/limits.rs`: the only place the spending limits live.
- `src/domain/recipes.rs`: endpoints, prices and response mapping.
- `src/domain/service.rs`: the use cases.

## Scope

- Owns: lists, recipes, research limits, the prospecting tools.
- Not here: holds, trims and settlement → `crates/ai_billing`
  (`pg_research_funding.rs`); the treg wire protocol → `crates/treg_client`;
  database storage → `crates/databases`.

## Boundaries

- Depends on: `ai_billing` (`ResearchFunding`), `treg_client`, `databases`
  ports, `entity_access_db_utils` (team share of a list's database).
- Used by: `ai_tools` (`ProspectingToolContext`, listed only when
  `TREG_API_KEY` is set), `agent_harness_service` (the `/prospecting`
  routes, the same `ProspectingApi`).

## Recipes

- Add a recipe: a `Recipe` variant in `domain/models.rs` → its call and
  parser in `domain/recipes.rs` (check the price with `treg catalog get` and
  keep it under the ceiling) → a tool in `inbound/toolset.rs`.

## Checks

- `cargo test -p prospecting --all-features` (the list store needs MacroDB).
  `tests/fake_treg_run.rs` runs the real store, databases and funding
  against fake treg and platform servers: holds, settlement, the run and day
  limits, a missing key and a refusing platform.

## Gotchas

- Tool output and `Stopped::message` carry rows and reasons only, never
  amounts. The app's screens show the limits, a search's worst case
  (`estimate`) and each run's charge (`runs`); never a per-call or per-row
  cost.
- The limits are fixed for phase 1 (owner decision 2026-11-20); raising them
  is the owner's decision. Do not add a setting without it.
- A trimmed hold is never under one credit, so cheap calls are funded in
  batches (`EMAIL_BATCH`), never one hold per call.
- A run is always settled, even when it stops early or fails; a settle that
  fails is left for recovery (`PgResearchFunding::unsettled_runs`).
- A run's history entry is written (running) before anything is held, and
  marked settled before its rows are saved. A request repeating a run id is
  answered from that entry (`replay`), so a retry after a failed save never
  calls treg or pays again. Lookups and claims are scoped to the team and
  the person: another person's run id is unknown to them and never taken
  over. The web app keeps each pending run id in local storage until a
  definitive answer (`features/prospecting/primitives/pending-runs.ts`).
