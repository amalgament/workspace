# Apps

## Repository-backed code projects

When `CODE_PROJECTS_ENABLED` is true on the agent harness, authenticated
`/code/projects` routes expose team-scoped repositories at the API root.
Workspace agents and public MCP receive CreateCodeProject, ListCodeProjects,
ListFiles, ReadFiles, WriteFiles, ProjectHistory, DiffProject, RestoreProject,
CreateDraft, MergeDraft and DropDraft. A write needs the branch's current
`base_sha`; a stale base returns 409 with `current_head`. With the switch off
the tools are not offered at all. A draft branch takes writes only while its
draft is open. Writes whose paths, message or content look like a credential
are refused. These tools do not approve or publish code. File reads return `encoding: utf8|base64`; writes
accept either encoding and require explicit content or `delete: true`.
A write whose content looks like a credential is refused with 400.
`GET /code/projects/{id}/drafts` lists the team's open drafts. In the
history route and ProjectHistory tool, omitted `ref` selects main; a draft
branch or commit SHA can be selected with `ref` before the result limit applies.
History follows version ancestry, so a draft used as the current version appears
in the main version list. Deleted projects leave the workspace immediately;
their stored code is purged after 30 days.
The project screen shows the 100 most recent main versions. With the
`enable-code-projects` web flag and `CODE_PROJECTS_ENABLED` on, open **Agents
→ Projects** to list projects, read files at a version or draft, see version
history, restore an earlier main version, or start, use, and discard a draft. **Ask AI to
change** starts a chat with the selected project in its prompt. File content
is read-only in this screen; restoring makes a new version and keeps history.
The web flag defaults off in every environment until the backend is ready.

An app is a workspace item holding a custom screen the AI wrote for a
person: HTML, CSS and JS, plus named workspace queries. Every AI edit and
every restore is a new version. It opens at `/app/app/<uuid>` like a
document. Each app the viewer can open also has its own button on the
sidebar rail (see [navigation.md](navigation.md#sidebar-a11y-names-are-load-bearing)).
Behind the `enable-apps` flag (`VITE_ENABLE_APPS=true|false`; on
locally, PostHog otherwise).

The owner's **Move to trash** in the app's bar (after a confirmation) moves
it to the trash: it leaves the rail, Drive and every open split at once, and
opens for no one. The AI brings it back with **RestoreFromTrash**
(`entityType: app`); the web has no list of trashed apps. Besides the team
(**Who can use this app**), the AI shares an app with one teammate through
**UpdateSharing** with their direct message as the channel; the app then
appears on that person's rail, with the databases it uses shared where the
owner owns them.

An app frame carries the workspace's component kit (`APP_KIT_CSS` in
`apps/web/src/features/block-app/core/srcdoc.ts`), and CreateApp's
description tells the AI to build with it: a 48px header with pill
actions, a panel sidebar of 32px rows (the open one highlighted), pill
tabs, tables with a sticky header, cards, badges, a dialog that is a
bottom sheet on a phone, and the empty state (a thin-line drawing on a
dashed platform, a bold title, one muted line and a white pill button). A
built app should look like the CRM or Tasks screens beside it; one that
looks unstyled was written without the kit classes.

## Creating and changing

- **Create → App** opens a new AI chat seeded with "Make an app that ". The
  AI reads the data with ListDatabases and DescribeDatabase and calls
  **CreateApp**; its tool card has **Open** and, in an agent session, stands
  on its own in the reply instead of folding into the tool group. Nothing
  opens by itself: the tool returns a `mention` and the AI links the app with
  that chip. Drive's **New → App** does the same outside folders.
- **Ask AI to change this** in the app's bar opens a chat that mentions the
  app; the AI calls **ReadApp**, then **EditApp** with the version it read.
  An edit made from an older version is refused (409), never lost silently.
  EditApp prefers `edits`: each replaces one exact block of the html, css,
  js or manifest (`oldText` must appear once); one that does not match saves
  nothing. Whole parts can still be sent for a small app. The result's
  `restorePoint` is the version before the edit; **RestoreApp** brings back
  any version (the AI's way to the same **Restore this version** below).
- After every CreateApp or EditApp the AI runs **TestApp**: the app's current
  version as the person, a short scripted flow (fill, click, select, check,
  waitForText, expectText, expectNoText), and a report of each step's visible
  text, console errors, failed workspace calls, toasts and the rows the flow
  added (read back). A test only adds rows and changes rows it added, never
  creates tasks or documents, and only records downloads, prints and copies.
  TestApp changes nothing itself: after a failed run the AI fixes the change
  or calls **RestoreApp** with EditApp's `restorePoint`, which the person
  approves. **RemoveAppTestRows** deletes exactly one run's rows (it is a
  delete, so it always asks). The browser behind TestApp is the
  `app_test_runner` container on the Amalgament host (headless Chromium with
  no network, reached over a Unix socket, one run at a time); a host without it answers that test runs are
  not available, and the AI says it could not run the app.
  An open app shows the new version as soon as the edit's result lands, in
  chats and agent sessions alike (the tool's response handler refetches it).
- An approved build plan's app page creates an app too: a board or list over
  the plan's new databases (see [build.md](build.md)), linked from the plan
  card once built.
- `POST /apps/examples/intake-board` creates the built-in client intake
  example (contacts, recent intake tasks, an Add intake form).
- Every version declares a manifest: the databases and tables it reads and
  writes, and whether it reads contacts, companies, tasks, documents or
  projects or creates tasks; the workspace images it shows (`files`), the
  sites it shows images from (`imageHosts`), and whether it saves files,
  prints, creates documents or copies text (`downloads`, `print`,
  `createDocuments`, `clipboard`). The AI writes it with the code; the build plan
  declares its databases. The server refuses a manifest naming a database the
  saver cannot open, a table not in it, or a query reading anything
  undeclared.

## Using

- Someone who did not save the current version first sees a card listing
  what it reads and changes ("Reads: Client intake (database), Your
  contacts") with **Allow** and **Cancel**; nothing of the app runs until they
  allow it. Consent is stored per viewer per app per manifest, so a change
  that reads or writes something new asks again; a code-only change does not.
- The app runs in a frame sandboxed with `allow-scripts allow-forms` and no
  `allow-same-origin`, under a content policy with no network that runs only
  the SDK prelude and the app's own script (by hash: no inline handlers such
  as `onclick`, no `<script>` in its HTML, no eval). A frame the app nests
  inherits that policy, so no script runs there without the prelude, which
  removes WebRTC first; inside a
  wrapper frame whose policy (`frame-src 'none'`) refuses every URL the app
  frame could navigate to, so leaving sends no request. It cannot
  read the page's cookies, storage or DOM. Its only way to data is the
  `workspace` SDK (runQuery, readRows, addRow, updateRow, listTasks,
  createTask, listContacts, listCompanies, runAction, toast, showFile, download,
  print, createDocument, copyText, plus the local helpers formatDate and today), which
  the host answers
  as the viewer, after checking each call, refusing any the manifest does not
  declare, and rate limiting it. Queries and row reads and writes go to the
  app's own `/apps/{id}/...` routes, where the server checks consent and the
  manifest again and limits each viewer per app (120 a minute, shared); a
  `readRows` statement sees only the declared tables of its database. It
  returns `columnInfo` (each column's type and a select's options). An app
  whose manifest has `cells: "labeled"` (what the AI tools save) gets a select
  cell as `{id, label, ids, labels}` and a date with no time as `YYYY-MM-DD`;
  an older app keeps option id arrays and instants.
- `workspace.me()` answers the signed-in viewer (`GET /apps/{id}/me`: user
  id, email, display name) with nothing declared or allowed; a published
  app's visitor is no one (`null`; the publish bridge's `me` action). An
  action's fixed value `{viewer: "user" | "name" | "email"}` is filled in by
  the server at write time from the signed-in viewer (the person the AI acts
  for when the AI runs it); that column takes no input, so a page cannot
  name someone else. In a text column it writes the display name (else the
  email), never the internal user id; a person column holds the user. The
  guide tells the AI to use it for "who did this" columns instead of a
  picker, `{viewer: "name"}` for a text "Added by", and never to write
  `me().userId` into a record.
- `listCompanies({query, limit})` and `listContacts({query, limit})` read the
  viewer's CRM companies and contacts, matched by name, domain or email when
  `query` is given (limit 1 to 500, default 20; a larger limit reads 500
  instead of failing). `listTasks` takes 1 to 50 the same way.
- Named actions: a version's manifest `actions` names what its buttons do
  (`{name, label, description, kind: addRow|updateRow, databaseId, tableId,
  inputs: [{name, columnId, required}], fixed}`), each writing a table its
  `writes` declares, so actions are never a new right and never ask for
  consent. A button calls `workspace.runAction(name, input)` with plain values;
  the host posts it to `POST /apps/{id}/actions/{name}`, where the server
  converts each input by its column's type and writes the row as the viewer,
  under the same consent check and per-viewer per-app limit. The AI
  (in the app and over MCP) drives any app the same way: **ListAppActions**
  lists its actions, named queries and, for an app that writes tables, the
  built-in `addRow`/`updateRow` (cells keyed by column id or name), which is
  how an app saved before actions is driven (they stay open on apps that
  declare actions too); **RunAppAction** runs one as the person
  (`GET /apps/{id}/actions` and the same POST route). Asked to add or change records
  through an app, the AI runs the action at once when the request gives the
  key values, and otherwise asks once, in one short question (the question
  tool when it fits), before running it; it never invents placeholder rows. A `createTask` action
  (needs `createTasks`) makes a workspace task instead of writing a row: its
  inputs and fixed values go to the task's `title`, `notes`, `dueDate`,
  `companyId` or `rowId`; the task is the person's (assigned to them, not
  started, shared in their team; by the AI acting for them when the AI runs
  it) and its body links the company, the row's database and the app. Actions
  only write declared tables and make tasks: nothing an action does sends
  outside the workspace. An open
  app shows an AI's change when it next loads its data.
- `showFile` hands the app a declared workspace image as a Blob the host
  fetched as the viewer (no URL reaches the app). Images from declared
  `imageHosts` load directly; those hosts are the only network the frame
  gets, and the consent card says they can receive data when the app also
  reads some. `download` and `print` wait for the person to choose **Save**
  or **Print** in a bar the host shows above the app; the host saves the
  file, or prints a script-free copy of the snapshot the app gave. The frame
  gets no new sandbox token for either. `createDocument` creates a markdown
  document as the viewer and answers its workspace link. `copyText` copies
  from the host page after a click in the app.
- Every call travels on a private channel the frame opens before app code
  runs; a page the frame navigates to has none and never reaches the bridge.
  Check: `bunx playwright test --config src/features/block-app/browser-test/playwright.config.ts`.
- If the app's code throws, or it tries to open another page, the frame is
  replaced by "This app stopped working" with **Run it again**, **Version
  history** and **Ask AI to change this**.
- **Version history** lists every version with its note; **Restore** saves
  the chosen one as the newest. Viewers without edit see the history but no
  Restore and no Ask AI.
- Apps are listed in Drive file tabs (My Files, Shared with me, All; not
  Recent, since apps keep no view history) and in Quick Access search. A team
  app opens only for its team's members.
- The owner of a team's app picks who else has it from the select in the
  app's bar: **Only me**, **Team can use** or **Team can edit** (`private`,
  `team`, `team_edit`; CreateApp and EditApp take the same values). Only the
  owner sees the select, and the server refuses anyone else's change. With
  **Team can edit**, teammates get **Ask AI to change this** and **Restore**;
  each of their edits is a version saved by them, checked against what they
  can open, and other viewers allow it again only when its manifest changed.
- The owner's **Publish** button (reads **Published** once live) opens a card
  that publishes the current version at `https://<business domain>/a/<slug>`
  for people outside the workspace. Published apps are public only: anyone
  with the link can open it, and there is no audience choice or invite list.
  The owner ticks which saved queries visitors see and which tables (and
  columns) they may add rows to; a sentence above **Publish** says exactly
  that. Under the choices it says what visitors won't get from this version's
  code: parts that read rows directly ("This app reads rows directly, and
  visitors can't see those..."), other features a published app doesn't
  offer, and saved queries the code runs that are not ticked. PublishApp and
  ReadPublication return the same as `visitorNote`. In the published app such
  a call rejects with an Error whose `code` is `not_available` and message
  "Visitors can't use this part of the app."; apps are told to catch it and
  confirm an add themselves. When a version this publish puts live (every
  version since the last publish) was saved by someone other than the owner,
  the card says "Version 2 was changed by <name>." ("by a teammate" when they
  have no name, never an email); PublishApp and ReadPublication return the
  same as `changedBy`. It does not stop publishing. Once live the card shows the link, **Copy link**, **Update** and
  **Unpublish**. An app published to invited people before this keeps that
  sign-in, and the card says updating opens it to anyone with the link. The
  AI's **PublishApp** takes no audience or invites and refuses either field.
  The chat AI finds it with tool search and the owner gets an approval card
  before anything is published, every time (a republish after an edit asks
  again); over public MCP an API key's or agent's PublishApp answers with an
  approvals link (`/app/approvals/<id>`) and runs once the owner approves.
- Publishing on the business's own subdomain: Settings → Domains lists the
  connected hostnames and, once one exists, **Connect your DNS provider**: the
  DNS host told from the domain's nameservers ("The DNS for tools.example.com
  is at Cloudflare..."), then Cloudflare, Vercel, DigitalOcean and Linode,
  the domain's own first, each **Connect** opening the token dialog
  (`features/token-connect`). Other hosts (GoDaddy, Namecheap, Route 53...)
  get the manual records under each hostname. Asked to "launch this as
  offers.example.com", the AI builds (or recreates, styled from the person's
  live site with **CaptureSite**, or **ReadSiteStyle** where capturing is
  off) a workspace app, then
  **FindDnsProvider**, **ConnectDomain**, **AddDomainRecords** (a card shows
  the exact records; only that subdomain's CNAME and TXT proofs are written,
  never the apex, email or other records, and nothing is changed or deleted),
  **DomainStatus**, and **PublishApp**. With no DNS provider connected it
  offers a **StartConnection** link, whose page (`/app/connect/<id>`) opens the
  same token dialog for token apps.
- Recreating the person's own website: asked to "build my site" or "recreate
  my website", the AI calls **CaptureSite** on it (a real browser draws each
  page at 1440 and 390 pixels; screenshots and copies of its images and
  fonts land in a "Site capture of <domain>" folder in the person's files),
  rebuilds it as an app, and checks it with **ComparePage** (scores per
  section; side-by-side images, original left, saved in the same folder)
  until it passes 0.9 or after 5 rounds. **ImportSite** starts an app (one
  page) or a code project of kind site (every page and its assets) from the
  site's own rendered page. Only a site the business controls: a hostname on
  its domain in Settings → Domains, a `_amalgament-site.<domain>` TXT record
  the refusal names, or the person confirming they own a site on their
  email's domain. Off unless the deployment has Browser Run set up.
- An app mention (`blockName` `app`) is a chip with the app's name and icon
  that opens it; one the viewer cannot open reads "No Access", a deleted one
  "Deleted". Dashboard mentions resolve the same way from the catalog.

## Apps that run on their own

Server code the AI writes (internally a worker, `crates/workspace_workers`;
people never see that word). It opens at `/app/worker/<uuid>` and is listed
in Drive file tabs as an App with a lightning icon, behind the same flag. Its
routes are the agent harness's `/workers`.

- **Create → App** asks the AI for an app; when no screen is needed it calls
  **CreateWorker** and tries it with **RunWorker**. **Ask AI to change** in
  the bar calls **ReadWorker** then **EditWorker**; **Ask AI to fix this** on
  a failed run reads it with **ListWorkerRuns** first.
- **Run** runs the current version as the viewer and waits up to 30 s; **Run
  with input** passes JSON. One line says how it went.
- **Runs** lists When, Started by, Result (Finished, Failed, Stopped,
  Running) and Time taken; a row opens what it received, returned or what
  went wrong, its notes, and its version with **Show code**. A run's link
  `?worker_version=N` (the AI tools return it as `codeUrl`) opens
  **Versions** with that version's code shown.
- **Versions** lists who saved each and when, with **Current** and **Restore
  this version** (confirm, then the toast "Restored. Future runs use this
  version."). A stale restore or allow shows "Someone changed this while you
  were looking" with **Reload**.
- A viewer who may not run the current version (they did not write it and
  have not allowed it) sees "This needs access to:" with one line per
  database, the code behind **Show code**, **Allow** and **Not now**; Run
  waits. The author, or someone who allowed it, can run it at once and sees a
  small "Allow to run on its own" prompt, which opens the same card. **Allow**
  also approves that exact version to run on its own as them; a support seat
  is refused that part and only allows its own attended runs.
- AI tools never allow or approve. **RunWorker** from a routine's session or
  any turn no person prompted runs only a version approved to run on its own.
- Team settings has **Let apps run on their own** for owners and admins; off,
  every app shows "Apps can't run on their own right now" and Run stays off.

## Not yet

Live refresh when records change, sharing UI (the API's `sharing` field is
owner-only), favorites, trash.
