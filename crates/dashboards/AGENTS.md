# dashboards

## What it is

Part of built things: the dashboard workspace item. A dashboard is a titled,
ordered list of widgets; each widget is a `workspace_query::QuerySpec` plus
how to show it (number, table, bar, list). It stores questions, never
answers.

## How it works

Reading a dashboard checks two gates, then runs every widget's query as the
viewer through `workspace_query`: the `entity_access` receipt
(`DashboardAccessLevelExtractor`, an alias of the shared own-grants
extractor), and the team rule (a team dashboard
renders only for that team's members, a teamless one only for its owner).
A widget whose query fails shows its error; the others still render.

## Start here

- `src/domain/service.rs`: the gates, validation and rendering.
- `src/domain/models.rs`: widget, sharing and API shapes.
- `src/inbound/axum_router.rs`: `/dashboards` routes (DSS mounts them).
- `src/inbound/toolset.rs` (feature `ai_tools`): `CreateDashboard`,
  `UpdateDashboard`, `ReadDashboard`, `ListDashboards`, `DeleteDashboard`
  (owner only, like `DELETE /dashboards/{id}`), minting receipts for
  the acting bot on the user's behalf like the database tools. A create whose
  widgets are refused deletes the new dashboard again.

## Scope

- Owns: `dashboard_entities`, dashboard grants (owner, team view), widgets.
- Not here: reading records → `crates/workspace_query`; access rules →
  `crates/entity_access`.

## Boundaries

- Depends on: `workspace_query`, `entity_access` (`AccessibleDashboards`,
  `get_user_team`), `entity_access_db_utils` (grants).
- Used by: `services/document_storage_service`, `ai_tools` (the tools and
  the build flow).

## Checks

- `cargo test -p dashboards --all-features` (`SQLX_OFFLINE` unset; needs a
  migrated local MacroDB). The router tests run real access checks and the
  real Soup repository over `crates/workspace_query/fixtures/workspace.sql`.

## Gotchas

- Sharing changes are owner-only even through PATCH; edit receipts are not
  enough.
- Widgets are stored as JSON with `widgets_version`; readers refuse any
  version but `WIDGETS_VERSION`.
- Not a Soup kind, not channel-shareable, not favoritable yet; `GET
  /dashboards` is the catalog.
- The tools return a trimmed answer (`ToolDashboard`): every number, at most
  5 record references per answer and 3 per group with a `moreRecords`
  count, and no `dependencies`. `ReadDashboard` with `widgetId` and
  `allRecords` returns one widget's full lists. The HTTP routes return the
  whole `RenderedDashboard`.
- Tool widgets name database columns by property definition id
  (`propertyId` in DescribeDatabase), never by column placement id.

## Related

- Design: `docs/amalgament-built-things.md` · Guide: `docs/guides/add-entity.md`
