//! A worker, its versions, and what reading one returns.

use chrono::{DateTime, Utc};
use entity_access::domain::models::{AccessError, AccessLevel};
use macro_user_id::user_id::MacroUserIdStr;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use workspace_apps::domain::models::DeclaredDatabase;

/// The stored source format's version. Readers refuse any other.
pub const SOURCE_VERSION: i16 = 1;
/// Largest worker source, in bytes: the code runner's own source limit.
pub const MAX_SOURCE_BYTES: usize = 64 * 1024;
/// Longest worker name, in characters.
pub const MAX_NAME_CHARS: usize = 200;
/// Longest version note, in characters.
pub const MAX_NOTE_CHARS: usize = 500;
/// Most databases one manifest list (reads or writes) names.
pub const MAX_MANIFEST_DATABASES: usize = 20;
/// Most tables one declared database names.
pub const MAX_MANIFEST_TABLES: usize = 50;
/// Most custom connections one manifest names.
pub const MAX_MANIFEST_CONNECTIONS: usize = 10;
/// Most custom connection changes one manifest names.
pub const MAX_MANIFEST_OPERATIONS: usize = 50;
/// Most connected apps one manifest names.
pub const MAX_MANIFEST_APPS: usize = 10;
/// Most actions one declared app names.
pub const MAX_MANIFEST_ACTIONS: usize = 50;
/// Longest app or action slug, in bytes.
pub const MAX_SLUG_BYTES: usize = 128;
/// Most CRM pipelines one manifest names.
pub const MAX_MANIFEST_PIPELINES: usize = 10;
/// Most fields one declared pipeline names.
pub const MAX_MANIFEST_FIELDS: usize = 50;

/// Connected-app actions workers may not use yet, by the words in their
/// names, matched as the start of a word (`CAMPAIGNS` too). Enrolling
/// someone in a campaign, workflow or sequence names them by a contact id
/// that do-not-contact cannot resolve, and texting and calling are off at
/// launch (owner decision). To lift one, remove its word here.
pub const HELD_WORKER_ACTION_WORDS: [&str; 9] = [
    "CAMPAIGN",
    "WORKFLOW",
    "SEQUENCE",
    "ENROLL",
    "SMS",
    "MMS",
    "WHATSAPP",
    "DIAL",
    "VOICEMAIL",
];

/// Messaging, email and telephony API hosts no custom connection may
/// reach, kept beside the held words above: the one list lives with the
/// connections (`custom_connections::domain::hosts`), which refuse them on
/// create and on every call.
pub use custom_connections::domain::hosts::MESSAGING_HOST_SUFFIXES;

/// Whether workers may not use `action` yet: it names a word in
/// [`HELD_WORKER_ACTION_WORDS`], places a call (the whole word `CALL`, so
/// listing calls is not held), or sends a text (`TEXT` with `SEND` or
/// `MESSAGE`, so reading a document's text is not held).
pub fn held_worker_action(action: &str) -> bool {
    let words: Vec<String> = action
        .to_ascii_uppercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect();
    let whole = |mark: &str| words.iter().any(|word| word == mark);
    words.iter().any(|word| {
        HELD_WORKER_ACTION_WORDS
            .iter()
            .any(|held| word.starts_with(held))
    }) || whole("CALL")
        || (whole("TEXT")
            && (whole("SEND") || words.iter().any(|word| word.starts_with("MESSAGE"))))
}

/// A connected app a worker calls, and the only actions it may run there.
/// The app is the connection's slug (`gmail`, `highlevel_mcp`); each action
/// is the provider's tool slug (`GMAIL_FETCH_EMAILS`), matched exactly.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DeclaredConnection {
    /// The app's slug, lower case.
    pub app: String,
    /// The provider actions the worker may run on it, upper case.
    pub actions: Vec<String>,
}

/// A change a worker makes through one of its custom connections: one of
/// the connection's confirmed operations, by method and path template. The
/// description is the connection's, filled in when the version is saved, and
/// is what the person allows; a call is refused once the connection's
/// operation no longer matches it exactly.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DeclaredOperation {
    /// The custom connection; also listed in `customConnections`.
    pub connection: Uuid,
    /// POST, PUT, PATCH or DELETE.
    #[cfg_attr(feature = "inbound", schema(value_type = String))]
    #[cfg_attr(feature = "ai_tools", schemars(with = "String"))]
    pub method: custom_connections::domain::models::FetchMethod,
    /// The operation's path template, exactly as the connection lists it.
    pub path: String,
    /// What it does in plain words, from the connection.
    #[serde(default)]
    pub description: String,
}

/// A CRM pipeline a worker changes entries of, and the only fields it may
/// set there. The name is the pipeline's, filled in when the version is
/// saved, and is what the person allowing it reads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DeclaredPipeline {
    /// The pipeline.
    pub pipeline_id: Uuid,
    /// The fields `worker.pipeline.upsertEntry` may set, the key field
    /// among them, by name. Any other field is refused.
    pub fields: Vec<String>,
    /// Whether it may add entries, not only change them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub create: bool,
    /// The pipeline's name.
    #[serde(default)]
    pub name: String,
    /// The columns those fields were when the version was saved, in the
    /// same order; filled in on save, whatever is sent. A call is held to
    /// these columns, so another column given an approved name is refused.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub field_ids: Vec<Uuid>,
}

/// A field name as it is compared, everywhere: trimmed and lowercased.
fn field_key(name: &str) -> String {
    name.trim().to_lowercase()
}

impl DeclaredPipeline {
    /// Whether the worker may set the field named `field`.
    pub fn sets(&self, field: &str) -> bool {
        let field = field_key(field);
        self.fields
            .iter()
            .any(|allowed| field_key(allowed) == field)
    }
}

/// What a worker version may reach while it runs. The worker routes refuse
/// every call outside it, and a person who did not write the version sees
/// it and allows it before it runs as them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WorkerManifest {
    /// Databases whose tables the worker reads.
    #[serde(default)]
    pub reads: Vec<DeclaredDatabase>,
    /// Databases whose tables the worker adds or changes rows in.
    #[serde(default)]
    pub writes: Vec<DeclaredDatabase>,
    /// The team's custom connections the worker calls with `worker.fetch`
    /// and `worker.verifySignature`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_connections: Vec<Uuid>,
    /// The changes the worker makes through those custom connections: only
    /// these, each one of the connection's confirmed operations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_operations: Vec<DeclaredOperation>,
    /// Connected apps the worker calls, each run on the running person's
    /// own connection, and the actions it may run there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connections: Vec<DeclaredConnection>,
    /// Whether the worker adds and matches the team's CRM contacts with
    /// `worker.crm.upsertContact`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub crm_contacts: bool,
    /// The CRM pipelines whose entries the worker changes with
    /// `worker.pipeline.upsertEntry`, each with the fields it may set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pipelines: Vec<DeclaredPipeline>,
}

impl WorkerManifest {
    /// The rights alone, without the display names, which is what a
    /// consent covers.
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
        let mut connections: Vec<DeclaredConnection> = self
            .connections
            .iter()
            .map(|declared| {
                let mut actions = declared.actions.clone();
                actions.sort_unstable();
                actions.dedup();
                DeclaredConnection {
                    app: declared.app.clone(),
                    actions,
                }
            })
            .collect();
        connections.sort_by(|a, b| a.app.cmp(&b.app));
        let mut custom_connections = self.custom_connections.clone();
        custom_connections.sort_unstable();
        custom_connections.dedup();
        // The description stays: it is what the person reads and allows.
        let mut custom_operations = self.custom_operations.clone();
        custom_operations.sort();
        custom_operations.dedup();
        let mut pipelines: Vec<DeclaredPipeline> = self
            .pipelines
            .iter()
            .map(|declared| {
                let mut fields: Vec<String> = declared
                    .fields
                    .iter()
                    .map(|field| field_key(field))
                    .collect();
                fields.sort_unstable();
                fields.dedup();
                let mut field_ids = declared.field_ids.clone();
                field_ids.sort_unstable();
                field_ids.dedup();
                DeclaredPipeline {
                    pipeline_id: declared.pipeline_id,
                    fields,
                    create: declared.create,
                    name: String::new(),
                    field_ids,
                }
            })
            .collect();
        pipelines.sort_by_key(|declared| declared.pipeline_id);
        Self {
            reads: strip(&self.reads),
            writes: strip(&self.writes),
            connections,
            custom_connections,
            custom_operations,
            crm_contacts: self.crm_contacts,
            pipelines,
        }
    }

    /// The declared pipeline `pipeline`, when the worker may change its
    /// entries.
    pub fn pipeline(&self, pipeline: Uuid) -> Option<&DeclaredPipeline> {
        self.pipelines
            .iter()
            .find(|declared| declared.pipeline_id == pipeline)
    }

    /// Whether the worker may run `action` on its `app` connection.
    pub fn allows_connection(&self, app: &str, action: &str) -> bool {
        self.connections.iter().any(|declared| {
            declared.app == app && declared.actions.iter().any(|allowed| allowed == action)
        })
    }

    /// Whether the worker may call through custom connection `connection`.
    pub fn calls_connection(&self, connection: Uuid) -> bool {
        self.custom_connections.contains(&connection)
    }

    /// Whether the worker declares `operation` of `connection` exactly as
    /// the connection lists it now: method, path template and description.
    pub fn makes_operation(
        &self,
        connection: Uuid,
        operation: &custom_connections::domain::models::WriteOperation,
    ) -> bool {
        self.calls_connection(connection)
            && self.custom_operations.iter().any(|declared| {
                declared.connection == connection
                    && declared.method == operation.method
                    && declared.path == operation.path
                    && declared.description == operation.description
            })
    }

    /// Whether the worker may write rows of `table` in `database`.
    pub fn writes_table(&self, database: Uuid, table: Uuid) -> bool {
        self.writes
            .iter()
            .any(|declared| declared.database_id == database && declared.table_ids.contains(&table))
    }

    /// The tables of `database` the worker may read.
    pub fn read_tables(&self, database: Uuid) -> Vec<Uuid> {
        self.reads
            .iter()
            .filter(|declared| declared.database_id == database)
            .flat_map(|declared| declared.table_ids.iter().copied())
            .collect()
    }
}

/// Who besides the owner can open and run a worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum WorkerSharing {
    /// Only the owner.
    Private,
    /// Everyone on the owner's team can open and run it, as themselves.
    Team,
}

/// A stored worker's identity and current version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worker {
    /// The worker's id.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// The owner.
    pub user_id: MacroUserIdStr<'static>,
    /// The team it belongs to; `None` when its owner had no team.
    pub team_id: Option<Uuid>,
    /// The version that runs.
    pub current_version: i32,
    /// When it was created.
    pub created_at: DateTime<Utc>,
    /// When it last changed.
    pub updated_at: DateTime<Utc>,
}

/// One saved state of a worker. Versions are never changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerVersion {
    /// Its number, from 1.
    pub version: i32,
    /// The ES module exporting `main`.
    pub source: String,
    /// What it may reach while it runs.
    pub manifest: WorkerManifest,
    /// What changed.
    pub note: String,
    /// Who saved it.
    pub created_by: String,
    /// When it was saved.
    pub created_at: DateTime<Utc>,
}

/// What one person allowed for a worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerConsent {
    /// The manifest rights they allowed.
    pub rights: WorkerManifest,
    /// The version they approved to run unattended as them, if any.
    pub approved_version: Option<i32>,
}

/// A worker as one person opens it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WorkerDetail {
    /// The worker's id.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// The owner's user id.
    pub owner_id: String,
    /// The team it belongs to.
    pub team_id: Option<Uuid>,
    /// Who besides the owner can open it.
    pub sharing: WorkerSharing,
    /// The viewer's access level.
    pub access: AccessLevel,
    /// The current version.
    pub version: i32,
    /// That version's code.
    pub source: String,
    /// What that version may reach.
    pub manifest: WorkerManifest,
    /// Who saved that version.
    pub author_id: String,
    /// Whether the viewer may run that version now, as themselves: they
    /// wrote it, or they allowed its manifest.
    pub consented: bool,
    /// Whether the viewer approved that exact version to run unattended,
    /// as them, from a schedule or an event.
    pub approved_unattended: bool,
    /// Whether it takes calls on an inbound webhook. The webhook's address
    /// is only ever shown to the person who turns it on or rotates it.
    pub webhook_enabled: bool,
    /// That version's note.
    pub note: String,
    /// When it was created.
    pub created_at: DateTime<Utc>,
    /// When it last changed.
    pub updated_at: DateTime<Utc>,
    /// The code project this worker is built from, if any. Its code then
    /// changes only when the project's files change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<Uuid>,
}

/// A worker in the viewer's catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WorkerSummary {
    /// The worker's id.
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

/// One entry of a worker's version history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WorkerVersionSummary {
    /// Its number.
    pub version: i32,
    /// What changed.
    pub note: String,
    /// Who saved it.
    pub created_by: String,
    /// When it was saved.
    pub created_at: DateTime<Utc>,
    /// Whether it is the version that runs.
    pub current: bool,
}

/// One saved version with its code, as the history opens it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WorkerVersionDetail {
    /// Its number.
    pub version: i32,
    /// Its code.
    pub source: String,
    /// What it may reach.
    pub manifest: WorkerManifest,
    /// What changed.
    pub note: String,
    /// Who saved it.
    pub created_by: String,
    /// When it was saved.
    pub created_at: DateTime<Utc>,
    /// Whether it is the version that runs.
    pub current: bool,
}

/// A new worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct CreateWorker {
    /// Its name.
    pub name: String,
    /// Its first version's code: an ES module exporting
    /// `async function main({ input, worker })`.
    pub source: String,
    /// What its first version may reach.
    #[serde(default)]
    pub manifest: WorkerManifest,
    /// Who besides the owner can open it; private when omitted.
    #[serde(default)]
    pub sharing: Option<WorkerSharing>,
    /// What the first version is; "Created" when omitted.
    #[serde(default)]
    pub note: Option<String>,
}

/// Changes to a worker. A new source or manifest saves a new version;
/// omitted fields stay as they are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UpdateWorker {
    /// A new name.
    #[serde(default)]
    pub name: Option<String>,
    /// The full new code.
    #[serde(default)]
    pub source: Option<String>,
    /// The full new manifest. A new source without one keeps the current
    /// manifest.
    #[serde(default)]
    pub manifest: Option<WorkerManifest>,
    /// What the new version changes.
    #[serde(default)]
    pub note: Option<String>,
    /// New sharing; owner only.
    #[serde(default)]
    pub sharing: Option<WorkerSharing>,
    /// The version the change was made from. When set and no longer
    /// current, nothing is saved, so a stale edit never hides a newer one.
    #[serde(default)]
    pub base_version: Option<i32>,
}

/// Bring back an earlier version, saved as a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RestoreWorker {
    /// The version to bring back.
    pub version: i32,
}

/// A person allowing one version's manifest, and optionally approving that
/// version to run unattended as them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ConsentToWorker {
    /// The version whose code and manifest the person saw. Refused when it
    /// is no longer current, so a consent never covers code not shown.
    pub version: i32,
    /// Also approve this exact version to run from schedules and events as
    /// them.
    #[serde(default)]
    pub unattended: bool,
}

/// Where a version built from a code project came from. An unattended
/// approval names the version row, so it pins exactly this code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionOrigin {
    /// The project commit the version was built from.
    pub commit_sha: String,
    /// Lower-case hex SHA-256 of the built source.
    pub bundle_sha256: String,
}

/// One version of a code project, built into a single module and ready to
/// become the next version of the project's worker.
#[derive(Debug, Clone)]
pub struct ProjectVersion {
    /// The project.
    pub project_id: Uuid,
    /// Its name, which a worker created for it takes.
    pub project_name: String,
    /// Who created the project. Only they bring its worker into being.
    pub project_creator: String,
    /// The project's team.
    pub team_id: Uuid,
    /// Who made the change, when that is known.
    pub author: Option<String>,
    /// What the change is, for the version history.
    pub note: String,
    /// Whether the change landed by using a draft. Others may have written
    /// a draft's commits, so the person who used it did not write it.
    pub merged: bool,
    /// The built ES module exporting `main`.
    pub source: String,
    /// The manifest as the project file states it, not yet checked.
    pub manifest: serde_json::Value,
    /// The commit and build the version pins.
    pub origin: VersionOrigin,
}

/// The worker version a project version became.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectWorkerVersion {
    /// The project's worker.
    pub worker_id: Uuid,
    /// The version that now runs.
    pub version: i32,
}

/// How many emails and messages a worker may send per UTC day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WorkerSendLimit {
    /// The worker's limit.
    pub limit: i32,
    /// The limit a worker has until its owner sets one.
    pub default: i32,
    /// The highest limit an owner may set.
    pub ceiling: i32,
}

/// The owner's new send limit for a worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetWorkerSendLimit {
    /// From 1 to the ceiling.
    pub limit: i32,
}

/// A team's worker switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WorkerControls {
    /// Whether every worker of the team is stopped.
    pub paused: bool,
}

/// Why a worker request was refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    /// The worker does not exist.
    #[error("worker not found")]
    NotFound,
    /// The version does not exist.
    #[error("version {0} of this worker does not exist")]
    VersionNotFound(i32),
    /// The caller lacks the access the request needs.
    #[error("you lack the access this worker request needs")]
    Forbidden,
    /// The worker belongs to a team the caller is not on.
    #[error("this worker belongs to another team")]
    OtherTeam,
    /// Workers belong to a team, so its owners can stop them.
    #[error("workers need a team, and you are not on one")]
    NoTeam,
    /// A support seat may not own or run workers.
    #[error("a support seat cannot own or run workers")]
    SupportSeat,
    /// The team stopped its workers.
    #[error("workers are paused for this team")]
    Paused,
    /// The edit was made from a version that is no longer current.
    #[error("this worker changed since version {base}; it is now at version {current}")]
    Stale {
        /// The version the edit was made from.
        base: i32,
        /// The current version.
        current: i32,
    },
    /// The call is outside the manifest, or the person has not allowed or
    /// approved the version.
    #[error("{0}")]
    Undeclared(String),
    /// A limit refused the run; the text is safe to show.
    #[error("{0}")]
    Refused(String),
    /// An outside API call failed; the text is a class and a plain
    /// sentence, never a secret, path or response body.
    #[error("{0}")]
    Upstream(String),
    /// The request is malformed.
    #[error("{0}")]
    Invalid(String),
    /// Access could not be checked.
    #[error("access check failed")]
    Access(#[source] AccessError),
    /// Something else failed.
    #[error("internal error: {0:?}")]
    Internal(rootcause::Report),
}
