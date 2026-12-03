# workspace_query

## What it is

Part of built things (dashboards first): typed, named queries over workspace
records (tasks, documents, projects, database rows) that run as the viewing
person. It is the only way a dashboard widget or an app's named query reads
data.

## How it works

A `QuerySpec` (source, filters, kind) becomes a Soup filter that opts into
the source's kind only (`src/domain/filter.rs`). `WorkspaceQueryImpl` pages
through `SoupService::get_user_soup_with_properties` as the viewer and
computes count, group-by count, list or sum in memory. Each `QueryResult`
carries the value, `as_of`, the contributing records (capped), the total, and
the `QueryDependencies` (entity types, team, property ids, table ids) a live
refresh will match changes against.

## Start here

- `src/domain/models.rs`: the spec and result shapes, and their limits.
- `src/domain/service.rs`: paging, aggregation, and the scan limit.

## Scope

- Owns: the query spec, its translation to Soup filters, and aggregation.
- Not here: access rules → Soup and `entity_access`; storing specs →
  `crates/dashboards`.

## Boundaries

- Depends on: `soup` (`ports` only), `item_filters`, `system_properties`.
- Used by: `dashboards`, `workspace_apps` (an app's named queries),
  `ai_tools` (build plans write query specs). The `json_schema` feature
  derives `schemars::JsonSchema` on the spec types for agent tools.

## Checks

- `cargo test -p workspace_query` (`SQLX_OFFLINE` unset; needs a migrated
  local MacroDB). The tests build the real Soup Postgres repository over
  `fixtures/workspace.sql` and prove a query never counts a record its viewer
  cannot open or one from another team.

## Gotchas

- Never read records any way other than Soup: no SQL here. Soup's access
  joins are the permission check.
- Sum and group-by aggregate in memory over at most `SCAN_LIMIT` records;
  past it the result says `complete: false`.
- Sum counts only records holding a number, so an inaccessible table sums to
  0 with no records; test access with a count.

## Related

- Design: `docs/amalgament-built-things.md`
