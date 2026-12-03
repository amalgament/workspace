# Prospecting

The Prospecting app builds research lists of companies, local businesses and
people from outside data providers (through treg), saves each as an ordinary
workspace database, and sends them on to the CRM or a CSV file. It is behind
the `enable-prospecting` flag (`VITE_ENABLE_PROSPECTING`; PostHog otherwise)
and works only where the deployment has a research key: without it the page
says "Prospecting isn't available on this workspace yet." and the AI has no
prospecting tools.

## The page

`/prospecting` uses the built-in app shell (the CRM's, Email's and Tasks'):

- **Left panel:** the title "Prospecting", **New** (Find people, Find
  companies, Find local businesses), **Lists** (each list with its row
  count; the newest opens first), **Runs** (Run history), and a footer with
  **Export CSV** (the open list, as a CSV document in a new split) and
  **Spending limits**.
- **A list:** the header has the list's name, **Refresh** (rerun the
  search, adding only new rows), **Find work emails** (people lists), **Send
  to CRM** (companies: no pipeline, an existing company pipeline or a new
  one; people: an existing people pipeline; an optional stage), **Open as
  database**, and **New search**. The rows show as a table: Name, Company
  (Website for companies), Role (Industry), Location, Source, and Status
  (Ready, or what the CRM still needs: No email / No website).
- **New search:** People, Companies or Local businesses, the search in plain
  words (job titles, industries, keywords, places, or a Google Maps search
  such as "dentists in Denver, CO"), a name, then the most the run can cost
  ("Up to $0.10 for this run"), the limits ($2 a run, $10 a day) and what
  the workspace's runs charged today. **Run search** opens the new list.
- **Run history:** every run, newest first, with its list, kind, rows
  added, why it stopped, and what it charged ("Settling" until settled,
  including by the hourly recovery). A retry of a failed run reuses its run
  id, so it is answered from that run and never charged twice.
- **Empty state:** the prospecting illustration, "Find your next
  customers.", and **New list**.
- After a run a notice says what was added and why it stopped early, if it
  did (run limit, daily limit, credit, spending limit, no more matches, or a
  provider failure). After a CRM send it also says how many people were left
  out as do not contact.

## AI and MCP

- Tools: `FindCompanies`, `FindLocalBusinesses`, `FindPeople`,
  `FindWorkEmails`, `RefreshProspectList`, `ListProspectLists`,
  `ReadProspectList`, `SendListToCrm`, `ExportProspectList`. The same tools
  are served over MCP and call the same service as the page's routes. A
  list is an ordinary database shared with the team, so database search and
  `QueryDatabase` read it too.
- `SendListToCrm` leaves out people whose email the workspace marks do not
  contact (or holds as not known to allow it) and counts them in
  `doNotContact`; if the check cannot answer, nothing is sent.
- Emailing or sharing a list composes existing tools: `ExportProspectList`
  then `CreateDraft` with the file, or `SendChannelMessage` mentioning the
  list's database. A scheduled refresh is a routine whose step runs
  `RefreshProspectList`.

## Limits and billing

- Each run may spend up to $2 of data and a workspace up to $10 a day,
  routines included; any one call is under $0.05. A run that reaches a limit
  stops and keeps what it found. Data is charged at cost from the
  workspace's credits, on the same bill as AI. The page shows the limits, a
  search's worst case before it runs, and each run's charge in the run
  history; the AI tools carry rows and reasons only, never amounts.
