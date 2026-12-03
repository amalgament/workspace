//! AI tools over the same [`AppService`] port and receipts as the HTTP
//! routes, so a tool reaches exactly what the API can. Other flows (such as
//! a chat build plan) create an app by calling [`CreateApp`] like any tool.

mod app_edits;
mod create_app;
mod edit_app;
mod list_app_actions;
mod list_apps;
mod read_app;
mod remove_app_test_rows;
mod restore_app;
mod run_app_action;
#[cfg(test)]
mod test;
mod test_app;

use std::sync::Arc;

use ai_toolset::{AsyncToolCollection, ToolCallError};
use entity_access::domain::models::{
    AccessError, AccessLevel, EntityAccessReceipt, RequiredPermission,
};
use entity_access::domain::ports::EntityAccessService;
use macro_user_id::user_id::MacroUserIdStr;
use model_entity::EntityType;
use uuid::Uuid;

use crate::domain::models::{
    AppDetail, AppError, AppManifest, DataShareOutcome, NamedQuery, SharedDatabase, TableSample,
};
use crate::domain::app_test::AppTesting;
use crate::domain::ports::AppService;

pub use app_edits::{AppEdit, EditPart};
pub use create_app::CreateApp;
pub use edit_app::EditApp;
pub use list_app_actions::ListAppActions;
pub use list_apps::{ListApps, ListedApp, ListedApps, MAX_LISTED_APPS};
pub use read_app::ReadApp;
pub use remove_app_test_rows::RemoveAppTestRows;
pub use restore_app::RestoreApp;
pub use run_app_action::RunAppAction;
pub use test_app::{NO_TEST_RUNS, TestApp};

/// What every app tool description shares: how app code reaches data.
pub const SDK_REFERENCE: &str = "An app is a screen that runs in a sandboxed frame: no network, no \
cookies, no storage, no access to the page around it. Write plain HTML (body only), CSS and JS \
(no imports, no external URLs, no fetch). The JS runs after the body loads and reaches data only \
through the global `workspace`, whose calls all return promises and run as the person viewing \
the app, with their permissions: \
`workspace.runQuery(name)` runs one of the app's named queries and returns \
{value, asOf, records, totalRecords, complete}, where value is {kind:'number', value} | \
{kind:'groups', groups:[{key, count, records}]} | {kind:'rows', rows:[{record:{entityType, id, \
title, databaseId?}, createdAt, updatedAt}]}; \
`workspace.readRows({databaseId, sql})` runs a read-only SELECT over that database's tables \
(table and column names as DescribeDatabase shows them) and returns {columns, columnInfo, rows, \
rowIds}: each row an object keyed by column name, and columnInfo [{name, type, options?}] with \
type text, number, boolean, date, dateRange, select, entity or row and, for a select column, \
every option as {id, label}. Cells read as: text, number and boolean as plain values; a select \
cell as {id, label, ids, labels} (id and label its first option; ids and labels every option, for \
multi-select) or null, so count by row.Stage?.label and mark the stored option with \
option.id === row.Stage?.id, never compare the cell itself to a label; a date with no time as a \
calendar day 'YYYY-MM-DD', which is not a moment: never pass it to new Date() (midnight UTC, \
the day before west of UTC), show it with workspace.formatDate(value), and compare days as \
strings; a date with a time as an ISO instant. These labeled cells need cells:'labeled' in the \
manifest (CreateApp sets it; EditApp sets it when it sends new js with a manifest, and keeps the \
stored one when it sends none). A manifest with no cells field, or cells:'raw', reads raw cells \
(select cells as option-id arrays, every date an instant): keep that handling, or rewrite it and \
send the full manifest with cells:'labeled'; \
`workspace.addRow({databaseId, tableId, cells})` and `workspace.updateRow({databaseId, tableId, \
rowId, cells})` write cells keyed by column id, each a value such as {type:'text', value:'Ada'}, \
{type:'number', value:3}, {type:'boolean', value:true}, {type:'date', value:'2026-11-06'} (a \
day; workspace.today() is the viewer's today; an instant works too), {type:'options', value:[optionIdOrExactLabel]} (each entry an \
option id or exact label) or {type:'clear'}; addRow returns {rowId}; \
`workspace.formatDate(value)` shows a day or instant in the viewer's locale; \
`workspace.listTasks({limit})` returns [{id, title, updatedAt}], `workspace.createTask({title})` {id}; \
`workspace.listContacts({query, limit})` and `workspace.listCompanies({query, limit})` return the \
viewer's CRM contacts [{id, name, email}] or companies [{id, name, domain}] whose name, email or \
domain contains query (newest first without one; limit 1 to 500, default 20; listTasks 1 to 50; \
to match many records, call listCompanies once with a large limit). CRM records are not in ContentSearch or NameSearch (use \
ListCompanies or SearchContacts); \
`workspace.me()` returns the signed-in person {userId, email, name} (null for a published app's \
visitor or a rejection with code 'not_available'), with nothing to declare: show who is working by \
name, never decide what to write by it, and never written into a record; \
`workspace.runAction(name, input)` runs one of the app's declared actions (below) and returns \
{action, rowId?, changedRowId?}; \
`workspace.page()` returns {path} (the site page shown) and `workspace.navigate(path)` moves to \
another ('/' or '/contact'); every move, Back and Forward included, fires window event \
'workspace:navigate' with detail {path}: show the page page() names at start and on that event, \
and make nav links call navigate (never location or href). Declare each page in the manifest's \
`pages` as {path, title, description}: published, each gets its own URL (at the root of its \
domain) and that title and description for the tab and search engines; \
`workspace.toast(message, {kind:'info'|'error'})` shows a notice; \
`workspace.showFile(fileId)` returns a declared image as a Blob (URL.createObjectURL); \
`workspace.download({name, data})` saves a Blob or text after the person confirms (csv, txt, md, \
json, pdf, zip, Office files or images, up to 25 MB); `workspace.print({title, html, css})` \
prints a static copy after the person confirms; `workspace.createDocument({title, markdown})` \
returns {documentId, url}; `workspace.copyText(text)` copies text from a click. \
Every app declares a manifest of what it reaches, and the bridge refuses anything else: `reads` \
and `writes` [{databaseId, tableIds}] for the tables readRows and named queries read and \
addRow/updateRow write; `contacts`, `companies`, `tasks` for listContacts, listCompanies, \
listTasks (and task queries); `createTasks`; `documents` and `projects` for named queries over \
them; `files` [{fileId}] for showFile; `imageHosts` ['images.example.com'] (plain host names) for \
<img>; `downloads`, `print`, `createDocuments`, `clipboard`. Every control that changes data runs \
a declared action, never addRow or updateRow itself, so the person's AI and MCP clients can press \
the same button (RunAppAction): declare each in `actions` as {name (such as addLoan), label, \
description, kind: 'addRow' | 'updateRow', databaseId, tableId (declared in `writes`), inputs: \
[{name, columnId, required, description}], fixed?: [{columnId, value}]} and call \
`workspace.runAction('addLoan', {borrower, amount, closeDate})` with plain values (text, numbers, \
booleans, 'YYYY-MM-DD', an option's label, a row id; updateRow also takes rowId). For a \
who-did-this column, use a fixed value {viewer: 'user'} for a person column, or {viewer: 'name'} \
for a text column such as Added by ({viewer: 'email'} for email): the server writes who pressed \
it (or who the AI acts for); never let an input set it. A task button is an action too: {name, \
label, description, kind: 'createTask', databaseId?, tableId?, inputs: [{name, field, \
required}], fixed?: [{field, value}]}, field 'title' (required), 'notes', 'dueDate', 'companyId' \
or 'rowId'; it needs createTasks, assigns the task to the person and returns {taskId}. Actions \
are not new rights, so adding one never asks for consent again; built-in addRow and updateRow \
stay open, but prefer an action. Declare exactly what the code uses: anyone but the saver must \
allow the manifest before the app runs. Use addEventListener, never inline handlers such as \
onclick. A refused call rejects with an Error whose message is safe to show. Published for visitors \
outside the workspace (a site page or sign-up form), an app answers only runQuery for \
the owner's chosen queries, addRow to the owner's chosen tables and columns, runAction for an \
addRow action with no viewer value whose inputs and fixed columns visitors may fill, me (null), \
page, navigate and toast; every other call rejects with code 'not_available'. So a visitor form \
writes with one row-adding action (or addRow) to one table, then shows its own confirmation \
(clear the form, add the entry to the page); a load that rejects with 'not_available' means \
nothing to show, never an error; lists visitors see come from named queries. PublishApp must \
allow that table and every column written in `inserts`, and its `visitorsCannotUse` must come \
back empty, or fix the app (or inserts) and publish again before saying it works for visitors. \
Calls are rate \
limited, so load data once and after writes, not in a loop. Use only ids from DescribeDatabase \
and ListDatabases; never invent them. Named queries are {name, query: {source: {kind:'tasks'} | \
{kind:'documents'} | {kind:'projects'} | {kind:'database_rows', tableId}, filters?: \
{properties?: [{propertyId, values:[{kind:'option', value:optionId} | {kind:'entity', \
value:userId}]}], assignedToMe?, updatedWithinDays?, createdWithinDays?}, query: {kind:'count'} | \
{kind:'group_count', propertyId} | {kind:'list', limit (1 to 50), sort?: 'recently_updated' | \
'recently_created'} | {kind:'sum', propertyId}}}; a name starts with a letter and uses letters, \
digits and _. Keep copy plain and short, and handle empty and error states. \
CreateApp and EditApp return `tables`: each declared table's columns and one row exactly as \
readRows returns it. Change an app with EditApp `edits` (exact blocks). Before you report the app \
done, run it with TestApp and check it: compare the cell handling with that sample row, check \
every total or count against QueryDatabase, check every data source (tables, named queries, \
CRM and task calls against ListCompanies, SearchContacts or the task tools) and say which you \
checked; fix with EditApp and check again. Send html, css and js as plain text, never in \
<![CDATA[ ]]>. \
The frame has the workspace look in light and dark: plain button, input, select, textarea, \
table, h1 to h3 and label look native. An app must look and work like the workspace's own \
CRM, Email, Calendar and Tasks screens: build it with the kit classes and write no CSS for what \
they cover, only layout CSS for anything else; never hard-code colors or fonts, or give a \
container a fixed pixel width. Kit: screen amg-app > amg-header (h1, then amg-actions) + \
amg-body > amg-sidebar (amg-heading labels, amg-item rows, each with an optional amg-meta \
count; mark the open one aria-current=\"page\") + amg-main; layout amg-page, amg-section, \
amg-stack, amg-row (wraps; amg-grow fills it), amg-grid, amg-toolbar, amg-nav (or a plain nav: \
put a page's links in it, so they sit together and never spread across a toolbar); amg-card \
(outlined and padded; put text in one, never straight on a bordered box of your own), \
amg-panel (filled), amg-list (rows with dividers), amg-table (sticky header; selected row \
aria-selected=\"true\") inside amg-scroll, amg-tabs of amg-tab buttons (aria-selected), \
amg-field (label, control, amg-help), amg-badge (+ amg-accent, amg-success, amg-warning, \
amg-danger or amg-outline), amg-muted, amg-error; a <dialog class=\"amg-modal\"> opened with \
showModal() (a bottom sheet on a phone) ending in amg-modal-actions; buttons are pills: \
amg-primary (or type=submit), amg-secondary, amg-accent, amg-ghost, amg-danger, amg-pill, sizes \
amg-sm, amg-lg, amg-icon. Every empty list is an amg-empty: an amg-empty-art (a default drawing, \
or your own thin-line svg), an h2, one short p and one button. Example: <div class=\"amg-app\"><header class=\"amg-header\"><h1>Loans</h1><div \
class=\"amg-actions\"><button class=\"amg-primary\">New loan</button></div></header><div \
class=\"amg-body\"><nav class=\"amg-sidebar\"><button class=\"amg-item\" \
aria-current=\"page\">Open<span class=\"amg-meta\">12</span></button></nav><main \
class=\"amg-main\">...</main></div></div>. \
Variables for layout rules: --amg-bg, --amg-panel, --amg-ink, --amg-ink-muted, \
--amg-accent, --amg-edge-muted, --amg-danger, --amg-space-1 to --amg-space-6, --amg-radius. \
One exception: a page the owner will publish on their own domain in their website's style. To \
build, copy, match or move their site (or a page), call CaptureSite first: each page at desktop \
and phone width with every section's layout, spacing, colors, fonts, text and images. Rebuild \
section by section with the same order, spacing, widths, colors and type, media queries for \
phones, and its images by address (hosts in imageHosts). ImportSite starts an exact copy from \
the rendered page. After each version run ComparePage (appId, captureId) and fix its worst \
differences with EditApp until it passes or 5 rounds, then show the side-by-side. Without \
CaptureSite, use ReadSiteStyle. Either way set its colors and fonts once as CSS variables on \
body (button shape, heading weight, nav and footer labels), show its logo as an <img>, and give \
each font a serif or sans-serif fallback (web fonts do not load). To put an outside page (another site, a vercel.app link) on their domain, recreate \
it as an app in their style on their connected hostname; never point their hostname at someone \
else's server.";

/// Service context for the apps AI tools.
pub struct AppsToolContext<Service, EntityAccess> {
    /// The apps service.
    pub service: Arc<Service>,
    /// Mints the access receipts the tools are gated on.
    pub entity_access_service: Arc<EntityAccess>,
    /// The agent that acts for the requesting user: the Macro AI bot unless
    /// the host runs a specific agent ([`Self::with_actor`]). RunAppAction
    /// records its writes and tasks as this agent's, for the user.
    pub actor: bot_id::BotId,
    /// Runs TestApp, where a test browser is wired; `None` answers that
    /// test runs are not available here.
    pub testing: Option<Arc<dyn AppTesting>>,
}

impl<Service, EntityAccess> Clone for AppsToolContext<Service, EntityAccess> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            entity_access_service: self.entity_access_service.clone(),
            actor: self.actor,
            testing: self.testing.clone(),
        }
    }
}

impl<Service: AppService, EntityAccess: EntityAccessService>
    AppsToolContext<Service, EntityAccess>
{
    /// A context over the apps service and entity access.
    pub fn new(service: Arc<Service>, entity_access_service: Arc<EntityAccess>) -> Self {
        Self {
            service,
            entity_access_service,
            actor: bot_id::MACRO_AI_BOT_ID,
            testing: None,
        }
    }

    /// Act as `actor`, for the requesting user, instead of the Macro AI bot.
    pub fn with_actor(mut self, actor: bot_id::BotId) -> Self {
        self.actor = actor;
        self
    }

    /// The same context, running TestApp through `testing`.
    pub fn with_testing(mut self, testing: Arc<dyn AppTesting>) -> Self {
        self.testing = Some(testing);
        self
    }

    /// Prove the requesting user holds `Permission` on `app_id`, saying what
    /// went wrong in words the model can act on.
    pub(crate) async fn receipt<Permission: RequiredPermission>(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_id: Uuid,
        verb: &str,
    ) -> Result<EntityAccessReceipt<Permission>, ToolCallError> {
        self.entity_access_service
            .generate_entity_access_receipt::<Permission>(
                user_id,
                None,
                &app_id.to_string(),
                EntityType::App,
            )
            .await
            .map_err(|error| {
                let description = match &error {
                    AccessError::NotFound(_) => format!("No app with id {app_id} exists."),
                    AccessError::Unauthorized | AccessError::UnauthorizedWithMessage(_) => {
                        format!("The user does not have permission to {verb} app {app_id}.")
                    }
                    AccessError::BadRequest(message) => message.to_string(),
                    AccessError::Unavailable(_) | AccessError::Internal(_) => {
                        format!("Access to app {app_id} could not be checked. Retry the call.")
                    }
                };
                ToolCallError {
                    description,
                    internal_error: error.into(),
                }
            })
    }
}

/// An app as the tools return it.
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolApp {
    /// The app's id, which opens it.
    pub app_id: Uuid,
    /// Its name.
    pub name: String,
    /// The version shown; pass it to EditApp as baseVersion.
    pub version: i32,
    /// What that version changed.
    pub note: String,
    /// Body markup.
    pub html: String,
    /// Stylesheet.
    pub css: String,
    /// Script.
    pub js: String,
    /// Named queries, as {name, query}.
    pub queries: Vec<serde_json::Value>,
    /// What it may reach through the bridge.
    pub manifest: AppManifest,
    /// Whether the user may edit it.
    pub can_edit: bool,
    /// How to link it in a reply; the app opens when the person clicks it.
    /// Results saved before this field existed have none.
    #[serde(default)]
    pub mention: String,
    /// After EditApp saved a new version: the version before it, kept in
    /// the history. RestoreApp brings it back (the person can in one click);
    /// bring it back if TestApp shows the change broke the app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_point: Option<i32>,
    /// What the tool fixed in the code it was sent, such as a CDATA wrapper
    /// it removed; absent when it saved the code as sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    /// After a save, each table the manifest declares as the app's code
    /// sees it: column ids, names, types and select options, and one row
    /// exactly as `workspace.readRows` returns it. Check the code against it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<TableSample>,
    /// After the app was shared with the team, or saved while shared: each
    /// database it declares and whether the team got the access it needs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_data: Vec<SharedDatabase>,
    /// The same in plain words. Tell the person what else was shared and
    /// what was not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_data_note: Option<String>,
}

/// How a reply names a database the app declares.
fn database_words(shared: &SharedDatabase) -> String {
    let name = if shared.name.is_empty() {
        format!("database {}", shared.database_id)
    } else {
        shared.name.clone()
    };
    format!("{name} ({})", shared.level.words())
}

/// What sharing the app did to its data, in words for the model to pass
/// on: what else the team got, what was skipped and why, and that making
/// the app private does not take the data back.
pub fn shared_data_note(shared: &[SharedDatabase]) -> Option<String> {
    if shared.is_empty() {
        return None;
    }
    let granted: Vec<String> = shared
        .iter()
        .filter(|data| {
            matches!(
                data.outcome,
                DataShareOutcome::Shared | DataShareOutcome::AlreadyShared
            )
        })
        .map(database_words)
        .collect();
    let waiting: Vec<String> = shared
        .iter()
        .filter_map(|data| match &data.outcome {
            DataShareOutcome::PendingOwner { owner_name, .. } => {
                Some(format!("{owner_name} to share {}", database_words(data)))
            }
            _ => None,
        })
        .collect();
    let skipped: Vec<String> = shared
        .iter()
        .filter_map(|data| match &data.outcome {
            DataShareOutcome::Skipped { reason } => {
                Some(format!("{}: {}", database_words(data), reason.words()))
            }
            _ => None,
        })
        .collect();
    let mut note = Vec::new();
    if !granted.is_empty() {
        note.push(format!(
            "Also shared with the team: {}.",
            granted.join(", ")
        ));
    }
    if !waiting.is_empty() {
        note.push(format!(
            "Waiting for {}: you cannot share these, so each owner was asked in their inbox, \
             and the team cannot load them in this app until they share.",
            waiting.join("; ")
        ));
    }
    if !skipped.is_empty() {
        note.push(format!(
            "Not shared, so the team cannot load it in this app until its owner shares it: {}.",
            skipped.join("; ")
        ));
    }
    note.push("Making the app private later does not unshare these databases.".to_owned());
    Some(note.join(" "))
}

/// The mention that links an app in an in-app reply.
pub fn mention(id: Uuid, name: &str) -> String {
    format!(
        "<m-document-mention>{}</m-document-mention>",
        serde_json::json!({"documentId": id, "documentName": name, "blockName": "app"})
    )
}

impl From<AppDetail> for ToolApp {
    fn from(app: AppDetail) -> Self {
        Self {
            mention: mention(app.id, &app.name),
            app_id: app.id,
            name: app.name,
            version: app.version,
            note: app.note,
            html: app.source.html,
            css: app.source.css,
            js: app.source.js,
            queries: app
                .queries
                .iter()
                .filter_map(|query| serde_json::to_value(query).ok())
                .collect(),
            manifest: app.manifest,
            can_edit: app.access >= AccessLevel::Edit,
            restore_point: None,
            notice: None,
            tables: Vec::new(),
            shared_data_note: shared_data_note(&app.shared_data),
            shared_data: app.shared_data,
        }
    }
}

const CDATA_OPEN: &str = "<![CDATA[";
const CDATA_CLOSE: &str = "]]>";

/// App code as the model meant it: a `<![CDATA[ ... ]]>` wrapper around the
/// whole of one part (an XML habit some models carry into tool calls) is
/// removed, since the frame would run or show it literally. Each part that
/// had one is named in `unwrapped`.
pub(crate) fn without_cdata(
    part: &'static str,
    code: &str,
    unwrapped: &mut Vec<&'static str>,
) -> String {
    let trimmed = code.trim();
    match trimmed
        .strip_prefix(CDATA_OPEN)
        .and_then(|inner| inner.strip_suffix(CDATA_CLOSE))
    {
        Some(inner) => {
            unwrapped.push(part);
            inner.trim_matches(['\n', '\r']).to_owned()
        }
        None => code.to_owned(),
    }
}

/// The saved app as a tool returns it: with what the tool fixed in its
/// code, and its declared tables sampled as the saver, so the model sees
/// the real cells. A sample that fails never fails the save.
pub(crate) async fn saved<Service: AppService>(
    service: &Service,
    user: &MacroUserIdStr<'static>,
    app: AppDetail,
    unwrapped: &[&'static str],
) -> ToolApp {
    let tables = service
        .sample_tables(user, &app.manifest)
        .await
        .inspect_err(|error| tracing::warn!(error = ?error, "app tables could not be sampled"))
        .unwrap_or_default();
    ToolApp {
        notice: cdata_notice(unwrapped),
        tables,
        ..ToolApp::from(app)
    }
}

/// The notice a tool result carries when it removed CDATA wrappers.
pub(crate) fn cdata_notice(unwrapped: &[&'static str]) -> Option<String> {
    (!unwrapped.is_empty()).then(|| {
        format!(
            "Removed a <![CDATA[ ... ]]> wrapper around {}; it was saved without it. Send html, \
             css and js as plain text, never wrapped.",
            unwrapped.join(", ")
        )
    })
}

fn tool_error(error: AppError) -> ToolCallError {
    ToolCallError {
        description: error.to_string(),
        internal_error: anyhow::Error::new(error),
    }
}

/// Parse the model's query list, naming the entry it got wrong.
fn parse_queries(queries: &[serde_json::Value]) -> Result<Vec<NamedQuery>, ToolCallError> {
    queries
        .iter()
        .enumerate()
        .map(|(index, query)| {
            serde_json::from_value::<NamedQuery>(query.clone()).map_err(|error| ToolCallError {
                description: format!(
                    "queries[{index}] is not a named query ({{name, query}}): {error}"
                ),
                internal_error: error.into(),
            })
        })
        .collect()
}

/// The apps tools; each runs directly after the user's access check.
pub fn apps_toolset<Service: AppService, EntityAccess: EntityAccessService>()
-> AsyncToolCollection<AppsToolContext<Service, EntityAccess>> {
    AsyncToolCollection::new()
        .add_tool::<CreateApp, AppsToolContext<Service, EntityAccess>>()
        .add_tool::<ReadApp, AppsToolContext<Service, EntityAccess>>()
        .add_tool::<EditApp, AppsToolContext<Service, EntityAccess>>()
        .add_tool::<ListApps, AppsToolContext<Service, EntityAccess>>()
        .add_tool::<ListAppActions, AppsToolContext<Service, EntityAccess>>()
        .add_tool::<RunAppAction, AppsToolContext<Service, EntityAccess>>()
        .add_tool::<RestoreApp, AppsToolContext<Service, EntityAccess>>()
        .add_tool::<TestApp, AppsToolContext<Service, EntityAccess>>()
        .add_tool::<RemoveAppTestRows, AppsToolContext<Service, EntityAccess>>()
}
