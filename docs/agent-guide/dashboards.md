# Dashboards

A dashboard is a workspace item holding an ordered list of widgets. Each
widget stores a question (a `workspace_query` spec: which records, which
filters, count / count by property / list / sum) and how to show the answer
(number, table, bar chart, list). It never stores the answer: opening a
dashboard runs every widget's query on the server as the viewer, so each
person sees only records they may open. Authoring is behind the
`enable-dashboards` flag (`VITE_ENABLE_DASHBOARDS=true|false`; on locally,
PostHog otherwise).

## Creating

- **Create → Dashboard** (Shift opens it in a new split) creates "Untitled
  dashboard" on the creator's team and opens it at `/app/dashboard/<uuid>`.
  Drive's **New → Dashboard** does the same outside folders.
- An empty dashboard shows **Add widget**. The form picks the records (tasks,
  documents, projects, or a database table by id), the question, the display,
  and filters: for tasks a Status option and **Assigned to me**; otherwise a
  property id with option ids; and "updated in the last N days".
  Count by property on tasks groups by Status.
- The AI builds dashboards with `CreateDashboard` and `UpdateDashboard`, and
  as part of a reviewed build plan (see [build.md](build.md)).

## Reading

- Each card shows the number, bars, table or list, **as of** the time the
  server read the records, and how many records it rests on ("most recent
  only" when the scan limit was reached). **View records** lists the records
  behind it; clicking one opens it (a row opens its database).
- Viewers without edit see the cards without **Add widget** or **Remove
  widget**. A dashboard renders only for members of its team; someone on
  another team gets "This dashboard belongs to another team" even if it was
  shared with them directly.

## Not yet

Live refresh when records change, select-option labels for
database columns (groups show option ids), sharing UI (the API's `sharing`
field is owner-only), Soup/Home listing, mentions, favorites, and trash.
