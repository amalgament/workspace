//! An app, its versions, and what reading one returns.

use chrono::{DateTime, Utc};
use entity_access::domain::models::{AccessError, AccessLevel};
use macro_user_id::user_id::MacroUserIdStr;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use workspace_query::{QueryError, QuerySpec};

/// The stored source format's version. Readers refuse any other.
pub const SOURCE_VERSION: i16 = 1;
/// Largest HTML, CSS or JS part of one version, in bytes.
pub const MAX_SOURCE_PART_BYTES: usize = 256 * 1024;
/// Most named queries one app version holds.
pub const MAX_QUERIES: usize = 20;
/// Longest app name, in characters.
pub const MAX_NAME_CHARS: usize = 200;
/// Longest version note, in characters.
pub const MAX_NOTE_CHARS: usize = 500;
/// Longest query name, in characters.
pub const MAX_QUERY_NAME_CHARS: usize = 64;
/// Most databases one manifest list (reads or writes) names.
pub const MAX_MANIFEST_DATABASES: usize = 20;
/// Most tables one declared database names.
pub const MAX_MANIFEST_TABLES: usize = 50;
/// Most workspace files one manifest may declare.
pub const MAX_MANIFEST_FILES: usize = 20;
/// Most image hosts one manifest may declare.
pub const MAX_MANIFEST_IMAGE_HOSTS: usize = 10;
/// Longest statement an app's readRows sends, in bytes.
pub const MAX_APP_SQL_BYTES: usize = 4_000;
/// Most cells one app row write carries.
pub const MAX_APP_CELLS: usize = 50;

/// An app's code: the body HTML, a stylesheet and a script. It runs in a
/// sandboxed frame and reaches data only through the workspace bridge.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AppSource {
    /// Markup placed inside `<body>`; no `<script>` or `<style>` needed.
    #[serde(default)]
    pub html: String,
    /// The stylesheet.
    #[serde(default)]
    pub css: String,
    /// The script, run after the body loads, with `workspace` in scope.
    #[serde(default)]
    pub js: String,
}

/// A workspace query the app may run by name. The app never sends a query
/// of its own: it can only ask for one stored here, and it runs as the viewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct NamedQuery {
    /// What the app calls it: a letter, then letters, digits or `_`.
    pub name: String,
    /// The question.
    pub query: QuerySpec,
}

/// One database an app version declares it reads or writes, and the tables
/// of it the app uses. The name is the database's name when the version was
/// saved, filled in by the server so a consent card can show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DeclaredDatabase {
    /// The database, from ListDatabases.
    pub database_id: Uuid,
    /// Its tables the app uses, from DescribeDatabase; at least one.
    pub table_ids: Vec<Uuid>,
    /// The database's name; set by the server on save, whatever is sent.
    #[serde(default)]
    pub name: String,
}

/// A workspace image an app version declares it shows (`showFile`). The
/// name is never taken from the app: the server clears it on save, so a
/// consent card cannot be told a file is something it is not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DeclaredFile {
    /// The file's document id; the saving person must be able to view it.
    pub file_id: Uuid,
    /// Cleared by the server on save, whatever is sent.
    #[serde(default)]
    pub name: String,
}

/// What an app version may reach through the bridge. The bridge refuses
/// every call outside it, and a viewer who did not write the version sees it
/// and allows it before the app runs. A version saved before manifests
/// existed has an empty one, so it may only show notices.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AppManifest {
    /// Databases whose tables the app reads (readRows, and named queries
    /// over their rows).
    #[serde(default)]
    pub reads: Vec<DeclaredDatabase>,
    /// Databases whose tables the app adds or changes rows in.
    #[serde(default)]
    pub writes: Vec<DeclaredDatabase>,
    /// Whether it reads the viewer's contacts (listContacts).
    #[serde(default)]
    pub contacts: bool,
    /// Whether it reads the viewer's companies (listCompanies).
    #[serde(default)]
    pub companies: bool,
    /// Whether it reads the viewer's tasks (listTasks, task queries).
    #[serde(default)]
    pub tasks: bool,
    /// Whether it creates tasks as the viewer (createTask).
    #[serde(default)]
    pub create_tasks: bool,
    /// Whether its named queries read the viewer's documents.
    #[serde(default)]
    pub documents: bool,
    /// Whether its named queries read the viewer's projects.
    #[serde(default)]
    pub projects: bool,
    /// Workspace images it shows (`showFile`), each fetched by the host as
    /// the viewer and handed over as data, never as a URL.
    #[serde(default)]
    pub files: Vec<DeclaredFile>,
    /// Sites it shows images from, as plain lowercase host names; the only
    /// network its frame gets. They can receive anything the app reads.
    #[serde(default)]
    pub image_hosts: Vec<String>,
    /// Whether it hands the viewer files to save (`download`), each after
    /// the viewer confirms.
    #[serde(default)]
    pub downloads: bool,
    /// Whether it prints what it shows (`print`), after the viewer confirms.
    #[serde(default)]
    pub print: bool,
    /// Whether it creates markdown documents as the viewer
    /// (`createDocument`).
    #[serde(default)]
    pub create_documents: bool,
    /// Whether it copies text to the viewer's clipboard (`copyText`).
    #[serde(default)]
    pub clipboard: bool,
    /// How readRows hands the code its cells. "labeled": a select cell is
    /// {id, label, ids, labels} and a date with no time is 'YYYY-MM-DD'.
    /// Absent or "raw" (every version saved before labeled cells): a select
    /// cell is an array of option ids and a date an ISO instant. Not a data
    /// right, so it never asks a viewer to allow the app again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "inbound", schema(ignore))]
    pub cells: Option<CellShape>,
    /// What the app's buttons do, as named actions: the app's code runs one
    /// with `workspace.runAction(name, input)`, and the AI and MCP clients
    /// run the same one with RunAppAction, so a button never works only
    /// when clicked. Each writes one table `writes` declares, so an action
    /// is never a new right and changing actions never asks for consent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "inbound", schema(ignore))]
    pub actions: Vec<AppAction>,
    /// The pages of an app that is a website: each path it shows as its own
    /// page, with that page's title and description. Published, each path is
    /// its own address (`/a/<link>/contact`, or `/contact` on the domain it
    /// is the site of), with this title and description, and in the site's
    /// sitemap; the code shows the page `workspace.page()` names. Not a
    /// right, so changing pages never asks for consent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "inbound", schema(ignore))]
    pub pages: Vec<AppPage>,
}

/// Most pages a manifest declares.
pub const MAX_PAGES: usize = 50;
/// Longest page path, title or description.
pub const MAX_PAGE_PATH_CHARS: usize = 100;
/// Longest page title.
pub const MAX_PAGE_TITLE_CHARS: usize = 120;
/// Longest page description.
pub const MAX_PAGE_DESCRIPTION_CHARS: usize = 300;

/// One page of an app that is a website.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AppPage {
    /// Its path: `/` for the home page, else lowercase words joined by `-`
    /// and `/`, such as `/contact` or `/services/roofing`.
    pub path: String,
    /// The page's title, for the browser tab and search results.
    pub title: String,
    /// One or two sentences for search results.
    #[serde(default)]
    pub description: String,
}

/// Most named actions one app version declares.
pub const MAX_ACTIONS: usize = 30;
/// Most inputs one action takes.
pub const MAX_ACTION_INPUTS: usize = 50;
/// Longest action label or description, in characters.
pub const MAX_ACTION_TEXT_CHARS: usize = 500;
/// The built-in actions every app with declared writes has: the bridge's
/// own row writes, held to its manifest. Apps saved before named actions
/// are driven through these.
pub const BUILTIN_ADD_ROW: &str = "addRow";
/// See [`BUILTIN_ADD_ROW`].
pub const BUILTIN_UPDATE_ROW: &str = "updateRow";
/// The input an `updateRow` action names its row with.
pub const ROW_ID_INPUT: &str = "rowId";

/// One thing an app does that changes data, by name: what a button, a form
/// or a menu item in it runs. The app's own code, the in-app AI and MCP
/// clients all run it the same way, as the person, through the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AppAction {
    /// What code and tools call it: a letter, then letters, digits or `_`,
    /// such as addLoan. Not addRow or updateRow, and not a query's name.
    pub name: String,
    /// The text of the button or form that runs it, such as "Add loan".
    #[serde(default)]
    pub label: String,
    /// What it does, in a sentence the AI reads before running it.
    #[serde(default)]
    pub description: String,
    /// What it does.
    pub kind: AppActionKind,
    /// For addRow and updateRow, the database it writes (one the manifest's
    /// `writes` declares). For createTask, optionally the database whose row
    /// the task is about (one it reads or writes), so the task links to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database_id: Option<Uuid>,
    /// The table in that database.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_id: Option<Uuid>,
    /// The values it takes. A row action writes each to its `columnId`; a
    /// createTask action puts each in its `field`. An updateRow action also
    /// takes `rowId`, the row it changes, without declaring it.
    #[serde(default)]
    pub inputs: Vec<AppActionInput>,
    /// Values it always uses, whatever the input, such as a status of
    /// "Paid" or a task title: each a column (or task field) and a value.
    #[serde(default)]
    pub fixed: Vec<AppActionFixedCell>,
}

impl AppAction {
    /// The (database, table) it names, when it names both.
    pub fn target(&self) -> Option<(Uuid, Uuid)> {
        self.database_id.zip(self.table_id)
    }
}

/// Where a createTask action's value goes on the task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum TaskField {
    /// The task's title (required, from an input or fixed).
    Title,
    /// Text for the task's body.
    Notes,
    /// The due day, 'YYYY-MM-DD'.
    DueDate,
    /// A CRM company the task links to, by id.
    CompanyId,
    /// The row of the action's table the task is about, by id.
    RowId,
}

/// The write an action makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum AppActionKind {
    /// Add one row.
    AddRow,
    /// Change one row, named by the `rowId` input.
    UpdateRow,
    /// Create a workspace task as the person; needs `createTasks`.
    CreateTask,
}

/// One value an action takes and the column it goes to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AppActionInput {
    /// Its key in the input object: a letter, then letters, digits or `_`.
    pub name: String,
    /// For a row action, the column it is written to, from DescribeDatabase.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column_id: Option<Uuid>,
    /// For a createTask action, where it goes on the task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<TaskField>,
    /// Whether the action refuses to run without it.
    #[serde(default)]
    pub required: bool,
    /// What to pass, such as "the borrower's company name".
    #[serde(default)]
    pub description: String,
}

/// A cell an action always writes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AppActionFixedCell {
    /// For a row action, the column.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column_id: Option<Uuid>,
    /// For a createTask action, the task field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<TaskField>,
    /// The value, plain (text, a number, true or false, a day, an option's
    /// label) or as a typed cell {type, value}.
    pub value: serde_json::Value,
}

/// Running one of an app's actions or named queries.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RunAppAction {
    /// The values, keyed by input name. For the built-in addRow:
    /// {tableId, databaseId?, cells}; for updateRow also rowId. Built-in
    /// cells are keyed by column id or exact column name.
    #[serde(default)]
    #[cfg_attr(feature = "inbound", schema(value_type = Object))]
    pub input: serde_json::Map<String, serde_json::Value>,
}

/// What running an action did.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AppActionRun {
    /// The action or query that ran.
    pub action: String,
    /// The row an addRow created; absent for a change or a query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_id: Option<Uuid>,
    /// The row an updateRow changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_row_id: Option<Uuid>,
    /// A named query's answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "inbound", schema(value_type = Option<Object>))]
    pub result: Option<serde_json::Value>,
    /// The task a createTask action created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
}

/// The person an app runs for: who `workspace.me()` names and who an
/// action's viewer value stamps. Read from the signed-in viewer on the
/// server, never from the page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AppViewer {
    /// Their workspace user id, what a person column holds.
    pub user_id: String,
    /// Their email.
    pub email: String,
    /// Their display name, when they set one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl AppViewer {
    /// The viewer behind `user`, with `name` when known.
    pub fn of(user: &MacroUserIdStr<'_>, name: Option<String>) -> Self {
        let id = user.as_ref();
        Self {
            user_id: id.to_owned(),
            email: id.split_once('|').map_or(id, |(_, email)| email).to_owned(),
            name,
        }
    }

    /// The name people read: the display name, else the email.
    pub fn display(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.email)
    }
}

/// A task an app action creates, as the data port carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAppTask {
    /// Its title.
    pub title: String,
    /// Its body, markdown: the notes, then links to what it is about.
    pub markdown: String,
    /// Its due day.
    pub due_date: Option<chrono::NaiveDate>,
    /// The viewer's team, for the task's number and sharing.
    pub team_id: Option<Uuid>,
    /// The agent making it for the viewer, when an agent runs the action;
    /// `None` when the viewer pressed the button themself.
    pub acting_bot: Option<bot_id::BotId>,
}

/// Longest task title an action creates, in characters.
pub const MAX_TASK_TITLE_CHARS: usize = 500;
/// Longest task notes an action writes, in characters.
pub const MAX_TASK_NOTES_CHARS: usize = 20_000;

/// One thing a person, the AI or an MCP client can do with an app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ListedAppAction {
    /// The name RunAppAction takes.
    pub name: String,
    /// "action" (one the app declares, what its buttons run), "query" (a
    /// named query it reads with) or "builtin" (a raw row write to a table
    /// it declares, which is how an app without actions writes).
    pub kind: String,
    /// The button or form text, when declared.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// What it does.
    pub description: String,
    /// Whether it changes data.
    pub writes: bool,
    /// What it takes: each input's name, the column it writes, its type
    /// and whether it is required.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<ListedActionInput>,
}

/// One input of a listed action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ListedActionInput {
    /// Its key in the input object.
    pub name: String,
    /// The column it writes, by name, when known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub column: String,
    /// What the column holds (text, number, boolean, date, select, row,
    /// ...), or "id" for rowId.
    #[serde(rename = "type")]
    pub kind: String,
    /// For a select column, its option labels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    /// Whether it must be given.
    pub required: bool,
    /// What to pass.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// What can be done with an app, as one viewer may do it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AppActions {
    /// The app.
    pub app_id: Uuid,
    /// Its name.
    pub name: String,
    /// The version these belong to.
    pub version: i32,
    /// Whether the viewer may run them now. False until they allow the
    /// current version in the app, which only they can do.
    pub consented: bool,
    /// Its declared actions first, then its named queries, then the
    /// built-in row writes.
    pub actions: Vec<ListedAppAction>,
}

/// The shape readRows gives an app's code its cells in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum CellShape {
    /// The first shape: a select cell is its option ids, a date an instant.
    Raw,
    /// A select cell is {id, label, ids, labels}; a day is 'YYYY-MM-DD'.
    Labeled,
}

/// Workspace API methods whose data is reached through the browser bridge.
/// The server checks their app manifest, consent and shared rate limit before
/// the host invokes the ordinary viewer-scoped API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum AppBridgeCapability {
    /// Read the viewer's tasks.
    ListTasks,
    /// Create a task as the viewer.
    CreateTask,
    /// Read the viewer's contacts.
    ListContacts,
    /// Read the viewer's companies.
    ListCompanies,
    /// Create a markdown document as the viewer.
    CreateDocument,
}

impl AppManifest {
    /// The rights alone, without the display names, which is what a
    /// viewer's consent covers.
    pub fn rights(&self) -> Self {
        let strip = |list: &[DeclaredDatabase]| {
            let mut list: Vec<DeclaredDatabase> = list
                .iter()
                .map(|declared| {
                    let mut table_ids = declared.table_ids.clone();
                    table_ids.sort_unstable();
                    table_ids.dedup();
                    DeclaredDatabase {
                        database_id: declared.database_id,
                        table_ids,
                        name: String::new(),
                    }
                })
                .collect();
            list.sort_by_key(|declared| declared.database_id);
            list
        };
        let mut files: Vec<DeclaredFile> = self
            .files
            .iter()
            .map(|file| DeclaredFile {
                file_id: file.file_id,
                name: String::new(),
            })
            .collect();
        files.sort_by_key(|file| file.file_id);
        files.dedup();
        let mut image_hosts: Vec<String> = self
            .image_hosts
            .iter()
            .map(|host| host.to_ascii_lowercase())
            .collect();
        image_hosts.sort_unstable();
        image_hosts.dedup();
        Self {
            reads: strip(&self.reads),
            writes: strip(&self.writes),
            files,
            image_hosts,
            // How cells read is not a right: changing it needs no consent.
            cells: None,
            // Every action writes a declared table, so actions are not
            // rights either.
            actions: Vec::new(),
            // Pages are addresses and titles, not data.
            pages: Vec::new(),
            ..self.clone()
        }
    }

    /// Whether readRows gives this version's code labeled cells.
    pub fn labeled_cells(&self) -> bool {
        self.cells == Some(CellShape::Labeled)
    }

    /// Whether the app may read rows of `table` in `database`.
    pub fn reads_table(&self, database: Uuid, table: Uuid) -> bool {
        Self::covers(&self.reads, database, table)
    }

    /// Whether the app declares the workspace file `file`.
    pub fn shows_file(&self, file: Uuid) -> bool {
        self.files.iter().any(|declared| declared.file_id == file)
    }

    /// Whether the app may write rows of `table` in `database`.
    pub fn writes_table(&self, database: Uuid, table: Uuid) -> bool {
        Self::covers(&self.writes, database, table)
    }

    /// The tables of `database` the app may read.
    pub fn read_tables(&self, database: Uuid) -> Vec<Uuid> {
        self.reads
            .iter()
            .filter(|declared| declared.database_id == database)
            .flat_map(|declared| declared.table_ids.iter().copied())
            .collect()
    }

    /// Each database the manifest declares, once, with the level its team
    /// needs to use the app: edit for one it writes, view for one it only
    /// reads. In declared order, reads first.
    pub fn data_needs(&self) -> Vec<DataNeed> {
        let mut needs: Vec<DataNeed> = Vec::new();
        for (list, level) in [
            (&self.reads, DataShareLevel::View),
            (&self.writes, DataShareLevel::Edit),
        ] {
            for declared in list {
                match needs
                    .iter_mut()
                    .find(|need| need.database_id == declared.database_id)
                {
                    Some(need) => {
                        need.level = need.level.max(level);
                        if need.name.is_empty() {
                            need.name.clone_from(&declared.name);
                        }
                    }
                    None => needs.push(DataNeed {
                        database_id: declared.database_id,
                        name: declared.name.clone(),
                        level,
                    }),
                }
            }
        }
        needs
    }

    /// Whether the app reads any table with this id, in any database.
    pub fn reads_any_table(&self, table: Uuid) -> bool {
        self.reads
            .iter()
            .any(|declared| declared.table_ids.contains(&table))
    }

    fn covers(list: &[DeclaredDatabase], database: Uuid, table: Uuid) -> bool {
        list.iter()
            .any(|declared| declared.database_id == database && declared.table_ids.contains(&table))
    }
}

/// A database the saving person can open, with its tables, for checking a
/// manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenableDatabase {
    /// The database.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// Its tables.
    pub table_ids: Vec<Uuid>,
}

/// The access an app's team gets to a database the app declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum DataShareLevel {
    /// The team can view it: the app only reads it.
    View,
    /// The team can edit it: the app writes it.
    Edit,
}

impl DataShareLevel {
    /// The grant level this is.
    pub fn access_level(self) -> AccessLevel {
        match self {
            Self::View => AccessLevel::View,
            Self::Edit => AccessLevel::Edit,
        }
    }

    /// Whether a team already holding `current` has at least this level.
    pub fn covered_by(self, current: Option<AccessLevel>) -> bool {
        current.is_some_and(|current| current >= self.access_level())
    }

    /// How a reply says it: "can view" or "can edit".
    pub fn words(self) -> &'static str {
        match self {
            Self::View => "can view",
            Self::Edit => "can edit",
        }
    }
}

/// One database a manifest declares and the level its team needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataNeed {
    /// The database.
    pub database_id: Uuid,
    /// Its name when the version was saved.
    pub name: String,
    /// The level the team needs.
    pub level: DataShareLevel,
}

/// Why a database an app declares was not shared with its team.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum DataShareSkip {
    /// The saver does not own the database and its owner could not be
    /// asked, so only its owner can share it.
    NotOwner,
    /// The database is gone or the person cannot open it.
    Unavailable,
    /// Sharing it failed; sharing the app again retries.
    Failed,
}

impl DataShareSkip {
    /// The reason in plain words, for a tool reply.
    pub fn words(self) -> &'static str {
        match self {
            Self::NotOwner => "only its owner can share it",
            Self::Unavailable => "it is gone or you cannot open it",
            Self::Failed => "it could not be shared; share the app again to retry",
        }
    }
}

/// What sharing an app with its team did to one database it declares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DataShareOutcome {
    /// The team was granted the level now.
    Shared,
    /// The team already held that level or more; nothing changed.
    AlreadyShared,
    /// The saver cannot share it, so its owner was asked to (in their
    /// inbox); the team cannot load it until they do.
    // Fields are renamed per variant: the schema derive ignores
    // `rename_all_fields`.
    #[serde(rename_all = "camelCase")]
    PendingOwner {
        /// The owner's display name, for "Waiting for <owner> to share
        /// <database>", or "its owner" when they set none. Never their
        /// email or user id: viewers of the app see it.
        owner_name: String,
    },
    /// Not shared, and why.
    Skipped {
        /// Why.
        reason: DataShareSkip,
    },
}

/// A database's owner, who alone can share it with the team.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseOwner {
    /// The owner's user id.
    pub user_id: String,
    /// Their display name, when they set one.
    pub name: Option<String>,
    /// Whether they are on the app's team. Only such an owner is asked or
    /// named: sharing with "the team" shares with the owner's own team.
    pub on_team: bool,
}

/// What a waiting owner is called when they set no name.
pub const UNNAMED_OWNER: &str = "its owner";

/// The id of one request to share `database` with `app`'s team at `level`:
/// the same for every save that needs it, so its owner is asked once.
/// Requests are filed under the team (`team_data_share`); the earlier
/// `data_share` ids were filed under the database, which the inbox never
/// lists, so a new name asks those owners once more where they can see it.
pub fn data_share_request_id(app: Uuid, database: Uuid, level: DataShareLevel) -> Uuid {
    let level = match level {
        DataShareLevel::View => "view",
        DataShareLevel::Edit => "edit",
    };
    Uuid::new_v5(&app, format!("team_data_share:{database}:{level}").as_bytes())
}

/// An owner's one-click share of a database a team app needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ApproveDataShare {
    /// The database to share with the app's team.
    pub database_id: Uuid,
    /// The level the owner was asked for.
    pub level: DataShareLevel,
}

/// What a saver who cannot share a database asks of its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataShareRequest {
    /// The request's stable id ([`data_share_request_id`]); asking twice
    /// with one id notifies once.
    pub request_id: Uuid,
    /// The database's owner, who is asked.
    pub owner: MacroUserIdStr<'static>,
    /// Who saved the version that uses it.
    pub saver: MacroUserIdStr<'static>,
    /// The app.
    pub app_id: Uuid,
    /// The app's name.
    pub app_name: String,
    /// The app's team, which the owner is on and the request is filed under.
    pub team_id: Uuid,
    /// The database.
    pub database_id: Uuid,
    /// Its name.
    pub database_name: String,
    /// The level the team needs.
    pub level: DataShareLevel,
}

/// A database an app declares, as sharing the app with its team left it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SharedDatabase {
    /// The database.
    pub database_id: Uuid,
    /// Its name.
    pub name: String,
    /// The level the app needs the team to have.
    pub level: DataShareLevel,
    /// What happened.
    pub outcome: DataShareOutcome,
}

/// Who besides the owner can open an app, and whether they can change it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum AppSharing {
    /// Only the owner.
    Private,
    /// Everyone on the owner's team can use it.
    Team,
    /// Everyone on the owner's team can use it and edit it. Changing who
    /// it is shared with stays the owner's.
    TeamEdit,
}

impl AppSharing {
    /// Whether the owner's team holds a grant on the app.
    pub fn is_shared(self) -> bool {
        !matches!(self, Self::Private)
    }
}

/// A stored app's identity and current version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// The app's id.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// The owner.
    pub user_id: MacroUserIdStr<'static>,
    /// The team it belongs to; `None` when its owner had no team.
    pub team_id: Option<Uuid>,
    /// The version it shows.
    pub current_version: i32,
    /// When it was created.
    pub created_at: DateTime<Utc>,
    /// When it last changed.
    pub updated_at: DateTime<Utc>,
}

/// One saved state of an app. Versions are never changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppVersion {
    /// Its number, from 1.
    pub version: i32,
    /// The code.
    pub source: AppSource,
    /// The queries it may run.
    pub queries: Vec<NamedQuery>,
    /// What it may reach through the bridge.
    pub manifest: AppManifest,
    /// What changed.
    pub note: String,
    /// Who saved it.
    pub created_by: String,
    /// When it was saved.
    pub created_at: DateTime<Utc>,
}

/// An app as one viewer opens it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AppDetail {
    /// The app's id.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// The owner's user id.
    pub owner_id: String,
    /// The team it belongs to.
    pub team_id: Option<Uuid>,
    /// Who besides the owner can open it.
    pub sharing: AppSharing,
    /// The viewer's access level.
    pub access: AccessLevel,
    /// The version shown.
    pub version: i32,
    /// That version's code.
    pub source: AppSource,
    /// That version's queries.
    pub queries: Vec<NamedQuery>,
    /// What that version may reach through the bridge.
    pub manifest: AppManifest,
    /// Who saved that version, so wrote the code that runs.
    pub author_id: String,
    /// Whether the viewer may run that version now: they wrote it, or they
    /// allowed its manifest. Until then the host runs nothing.
    pub consented: bool,
    /// That version's note.
    pub note: String,
    /// When it was created.
    pub created_at: DateTime<Utc>,
    /// When it last changed.
    pub updated_at: DateTime<Utc>,
    /// After the owner shares the app with the team, or saves a version
    /// while it is shared: each database the version declares and whether
    /// the team got the access the app needs. Empty otherwise. Making the
    /// app private never takes these grants back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_data: Vec<SharedDatabase>,
    /// For the owner: how many channels the app is shared with directly,
    /// besides the team (a person's DM counts as one). Zero for anyone else.
    #[serde(default)]
    pub shared_channels: u32,
}

/// An app in the viewer's catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AppSummary {
    /// The app's id.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// The owner's user id.
    pub owner_id: String,
    /// The viewer's access level.
    pub access: AccessLevel,
    /// When it was created.
    pub created_at: DateTime<Utc>,
    /// When it last changed.
    pub updated_at: DateTime<Utc>,
}

/// One channel's grant on an app: a direct message shares the app with that
/// one teammate, as a document is shared. `None` removes the grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelShare {
    /// The channel, such as the direct message with the teammate.
    pub channel_id: Uuid,
    /// View (use) or edit (change); `None` removes the channel's grant.
    pub level: Option<DataShareLevel>,
}

/// What sharing an app with channels did: each channel granted, and for each
/// database the app declares, whether that channel can now reach it.
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelSharing {
    /// Each declared database and what happened to its grant for the channel.
    pub shared_data: Vec<(Uuid, SharedDatabase)>,
}

/// An app as a short outline for the AI's workspace map: what it is called
/// and what its current version reaches and does, so a model can go from a
/// person's words to the app, its data and its buttons without searching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppOutline {
    /// The app's id.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// The databases its current version reads or writes, each once, by
    /// id and name.
    pub databases: Vec<(Uuid, String)>,
    /// The names of its declared actions, in manifest order.
    pub actions: Vec<String>,
}

impl AppOutline {
    /// The outline of app `id` named `name` at `version`.
    pub fn of(id: Uuid, name: String, version: &AppVersion) -> Self {
        let mut databases: Vec<(Uuid, String)> = Vec::new();
        let declared = version
            .manifest
            .reads
            .iter()
            .chain(&version.manifest.writes);
        for database in declared {
            if !databases.iter().any(|(id, _)| *id == database.database_id) {
                databases.push((database.database_id, database.name.clone()));
            }
        }
        Self {
            id,
            name,
            databases,
            actions: version
                .manifest
                .actions
                .iter()
                .map(|action| action.name.clone())
                .collect(),
        }
    }
}

/// One entry of an app's version history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AppVersionSummary {
    /// Its number.
    pub version: i32,
    /// What changed.
    pub note: String,
    /// Who saved it.
    pub created_by: String,
    /// When it was saved.
    pub created_at: DateTime<Utc>,
    /// Whether the app shows it now.
    pub current: bool,
}

/// A new app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct CreateApp {
    /// Its name.
    pub name: String,
    /// Its first version's code.
    #[serde(default)]
    pub source: AppSource,
    /// Its first version's queries.
    #[serde(default)]
    pub queries: Vec<NamedQuery>,
    /// What its first version may reach through the bridge.
    #[serde(default)]
    pub manifest: AppManifest,
    /// Who besides the owner can open it; private when omitted.
    #[serde(default)]
    pub sharing: Option<AppSharing>,
    /// What the first version is; "Created" when omitted.
    #[serde(default)]
    pub note: Option<String>,
}

/// Changes to an app. A new source or query list saves a new version;
/// omitted fields stay as they are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UpdateApp {
    /// A new name.
    #[serde(default)]
    pub name: Option<String>,
    /// The full new code.
    #[serde(default)]
    pub source: Option<AppSource>,
    /// The full new query list.
    #[serde(default)]
    pub queries: Option<Vec<NamedQuery>>,
    /// The full new manifest. A new source or query list without one keeps
    /// the current manifest.
    #[serde(default)]
    pub manifest: Option<AppManifest>,
    /// What the new version changes.
    #[serde(default)]
    pub note: Option<String>,
    /// New sharing; owner only.
    #[serde(default)]
    pub sharing: Option<AppSharing>,
    /// The version the change was made from. When set and no longer
    /// current, nothing is saved, so a stale edit never hides a newer one.
    #[serde(default)]
    pub base_version: Option<i32>,
}

/// Bring back an earlier version, saved as a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RestoreApp {
    /// The version to bring back.
    pub version: i32,
}

/// A viewer allowing one version's manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ConsentToApp {
    /// The version whose manifest the viewer saw and allowed. Refused when
    /// it is no longer current, so a consent never covers code not shown.
    pub version: i32,
}

/// An app reading rows: one `SELECT` over its declared tables of one
/// database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ReadAppRows {
    /// The database.
    pub database_id: Uuid,
    /// The statement; it sees only the tables the manifest declares.
    pub sql: String,
}

/// The rows a read returned, each keyed by column name with plain values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AppRows {
    /// Each column as {name, type}, in select-list order; a select column
    /// also carries its options as {id, label}.
    #[cfg_attr(feature = "inbound", schema(value_type = Vec<Object>))]
    pub column_info: Vec<AppColumn>,
    /// The column names, in select-list order.
    pub columns: Vec<String>,
    /// The id of the row behind each result row; empty for an aggregate.
    pub row_ids: Vec<String>,
    /// One object per row, keyed by column name.
    #[cfg_attr(feature = "inbound", schema(value_type = Vec<Object>))]
    pub rows: Vec<serde_json::Map<String, serde_json::Value>>,
    /// The same rows in the raw shape (select cells as option ids, dates as
    /// instants), for code saved before labeled cells; never sent as is.
    #[serde(skip)]
    pub raw_rows: Vec<serde_json::Map<String, serde_json::Value>>,
}

impl AppRows {
    /// The read as code expecting `labeled` (or else raw) cells reads it.
    pub fn in_shape(mut self, labeled: bool) -> Self {
        if !labeled {
            self.rows = std::mem::take(&mut self.raw_rows);
        }
        self.raw_rows = Vec::new();
        self
    }
}

/// One column of a read, as an app sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppColumn {
    /// The name or alias the statement gave it; the key in each row.
    pub name: String,
    /// What its cells hold: text, number, boolean, date, dateRange, select,
    /// entity or row.
    #[serde(rename = "type")]
    pub kind: String,
    /// For a select column, every option it has, in display order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<AppOption>,
}

/// Most tables a save samples for the model that wrote the app.
pub const MAX_SAMPLED_TABLES: usize = 10;

/// One declared table as the app's code will see it, sampled when a tool
/// saves the app so the model checks its code against real cells instead of
/// guessing their shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct TableSample {
    /// The database.
    pub database_id: Uuid,
    /// The table.
    pub table_id: Uuid,
    /// The name a readRows statement uses for it.
    pub sql_name: String,
    /// Its columns, in display order.
    pub columns: Vec<SampledColumn>,
    /// One row exactly as `workspace.readRows` returns it to the app; absent
    /// when the table is empty or could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_row: Option<serde_json::Map<String, serde_json::Value>>,
    /// Why the table could not be read, when it could not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A sampled table's column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SampledColumn {
    /// The column id that addRow and updateRow key cells by.
    pub id: Uuid,
    /// Its name: the key in each row readRows returns.
    pub name: String,
    /// What its cells hold, as readRows' columnInfo names it.
    #[serde(rename = "type")]
    pub kind: String,
    /// Whether a cell holds several values.
    pub multi: bool,
    /// For a select column, every option it has, in display order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<AppOption>,
}

/// A select option: the id writes may name, and the label people see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
pub struct AppOption {
    /// The option id.
    pub id: String,
    /// Its label.
    pub label: String,
}

/// An app adding a row to a table its manifest declares it writes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AddAppRow {
    /// The database.
    pub database_id: Uuid,
    /// The table.
    pub table_id: Uuid,
    /// The new row's cells: an object keyed by column id, or a list of
    /// `{column, value}`.
    #[serde(deserialize_with = "models_databases::cell_writes")]
    pub cells: Vec<models_databases::CellWrite>,
}

/// An app changing cells of one row of a table its manifest declares it
/// writes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UpdateAppRow {
    /// The database.
    pub database_id: Uuid,
    /// The table.
    pub table_id: Uuid,
    /// The row.
    pub row_id: Uuid,
    /// The cells to write: an object keyed by column id, or a list of
    /// `{column, value}`.
    #[serde(deserialize_with = "models_databases::cell_writes")]
    pub cells: Vec<models_databases::CellWrite>,
}

/// A row write's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AppRowWritten {
    /// The row an add created; `None` for a change.
    pub row_id: Option<Uuid>,
}

/// A program adding or changing the one row of a table whose key column
/// holds the key cell's value: the row is changed when one has it, added
/// otherwise. `cells` must hold the key column.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UpsertAppRow {
    /// The database.
    pub database_id: Uuid,
    /// The table.
    pub table_id: Uuid,
    /// The column whose value names the row.
    pub key_column_id: Uuid,
    /// The row's cells, the key column's among them: an object keyed by
    /// column id, or a list of `{column, value}`.
    #[serde(deserialize_with = "models_databases::cell_writes")]
    pub cells: Vec<models_databases::CellWrite>,
}

/// An upsert's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AppRowUpserted {
    /// The row that was changed or added.
    pub row_id: Uuid,
    /// Whether it was added.
    pub created: bool,
}

/// Longest text key an upsert matches on, in bytes.
pub const MAX_UPSERT_KEY_BYTES: usize = 1024;

/// The key cell of an upsert's `cells`: text (not blank) or a number, so two
/// writers name the same row the same way. Answers why it is refused
/// otherwise.
pub fn upsert_key(
    cells: &[models_databases::CellWrite],
    key_column: Uuid,
) -> Result<&models_databases::CellValue, String> {
    let mut keys = cells
        .iter()
        .filter(|cell| *cell.column.as_uuid() == key_column);
    let Some(key) = keys.next() else {
        return Err("the cells must include the key column".to_owned());
    };
    if keys.next().is_some() {
        return Err("the cells name the key column twice".to_owned());
    }
    match &key.value {
        models_databases::CellValue::Text(text)
            if !text.trim().is_empty() && text.len() <= MAX_UPSERT_KEY_BYTES =>
        {
            Ok(&key.value)
        }
        models_databases::CellValue::Number(number) if number.is_finite() => Ok(&key.value),
        _ => Err(format!(
            "the key column's value must be text (1 to {MAX_UPSERT_KEY_BYTES} bytes) or a number"
        )),
    }
}

/// The key as one stable string, for the lock that keeps two upserts of the
/// same key from both adding a row.
pub fn upsert_key_text(key: &models_databases::CellValue) -> String {
    match key {
        models_databases::CellValue::Text(text) => format!("t:{text}"),
        models_databases::CellValue::Number(number) => format!("n:{number}"),
        other => format!("o:{other:?}"),
    }
}

/// One row write as the data port carries it.
#[derive(Debug, Clone, PartialEq)]
pub enum RowWrite {
    /// Add a row.
    Add {
        /// The table.
        table_id: Uuid,
        /// Its cells.
        cells: Vec<models_databases::CellWrite>,
    },
    /// Change one row.
    Update {
        /// The table.
        table_id: Uuid,
        /// The row.
        row_id: Uuid,
        /// Its new cells.
        cells: Vec<models_databases::CellWrite>,
    },
}

/// Why the data port refused or failed a read or write.
#[derive(Debug, thiserror::Error)]
pub enum AppDataError {
    /// Refused, with a message safe to show the app.
    #[error("{0}")]
    Refused(String),
    /// Something else failed.
    #[error("app data failed: {0:?}")]
    Internal(rootcause::Report),
}

/// Why an app request was refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// The app does not exist.
    #[error("app not found")]
    NotFound,
    /// The version does not exist.
    #[error("version {0} of this app does not exist")]
    VersionNotFound(i32),
    /// The app has no query by that name.
    #[error("this app has no query named {0:?}")]
    QueryNotFound(String),
    /// The app has no action or query by that name.
    #[error("this app has no action or query named {0:?}; ListAppActions lists what it has")]
    ActionNotFound(String),
    /// The caller lacks the access the request needs.
    #[error("you lack the access this app request needs")]
    Forbidden,
    /// The app belongs to a team the viewer is not on.
    #[error("this app belongs to another team")]
    OtherTeam,
    /// Team sharing needs a team.
    #[error("you are not on a team, so an app cannot be shared with one")]
    NoTeam,
    /// The edit was made from a version that is no longer current.
    #[error("this app changed since version {base}; it is now at version {current}")]
    Stale {
        /// The version the edit was made from.
        base: i32,
        /// The current version.
        current: i32,
    },
    /// The call is outside what the app's manifest declares, or the viewer
    /// has not allowed the manifest yet.
    #[error("{0}")]
    Undeclared(String),
    /// The viewer ran this app's queries too often.
    #[error("too many queries from this app; wait a moment and try again")]
    RateLimited,
    /// The version declares a database the saver cannot open. `name` is
    /// its name when the version was saved, empty for a new manifest.
    #[error("{}", data_unavailable_words(name, *database_id))]
    DataUnavailable {
        /// The database.
        database_id: Uuid,
        /// Its stored name, if any.
        name: String,
    },
    /// The request is malformed.
    #[error("{0}")]
    Invalid(String),
    /// A stored query is invalid.
    #[error("query {name:?}: {source}")]
    InvalidQuery {
        /// The query's name.
        name: String,
        /// Why.
        #[source]
        source: QueryError,
    },
    /// Access could not be checked.
    #[error("access check failed")]
    Access(#[source] AccessError),
    /// Something else failed.
    #[error("internal error: {0:?}")]
    Internal(rootcause::Report),
}

/// What a refused save says about a database the saver cannot open.
fn data_unavailable_words(name: &str, database_id: Uuid) -> String {
    if name.is_empty() {
        format!("database {database_id} does not exist or you cannot open it")
    } else {
        format!("You can't open {name}, which this version uses. Ask the owner to share it.")
    }
}
