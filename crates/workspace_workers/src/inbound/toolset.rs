//! AI tools over the same [`WorkerService`] and [`WorkerRunService`] ports
//! and receipts as the HTTP routes, so a tool reaches exactly what the API
//! can. No tool allows or approves a version: only a person's own signed-in
//! session does that, on the consent card in the workspace.

mod create_worker;
mod edit_worker;
mod list_worker_runs;
mod read_worker;
mod run_worker;
#[cfg(test)]
mod test;

use std::marker::PhantomData;
use std::sync::Arc;

use ai_toolset::outside::CallOrigin;
use ai_toolset::{AsyncToolCollection, RequestContext, ToolCallError};
use async_trait::async_trait;
use bot_id::BotId;
use entity_access::domain::models::{
    AccessError, AccessLevel, EntityAccessReceipt, RequiredPermission,
};
use entity_access::domain::ports::EntityAccessService;
use macro_user_id::user_id::MacroUserIdStr;
use model_entity::EntityType;
use uuid::Uuid;
use workspace_apps::domain::models::DeclaredDatabase;

use crate::domain::models::{WorkerDetail, WorkerError, WorkerManifest};
use crate::domain::ports::WorkerService;
use crate::domain::run::models::{RunAs, RunTrigger, StartRun, WorkerRun};
use crate::domain::run::ports::WorkerRunService;

pub use create_worker::CreateWorker;
pub use edit_worker::EditWorker;
pub use list_worker_runs::ListWorkerRuns;
pub use read_worker::ReadWorker;
pub use run_worker::RunWorker;

/// What every writing tool's description shares: the code contract.
pub const CODE_REFERENCE: &str = "A worker is server code that runs on its own, with no screen: \
an ES module (at most 64 KiB) exporting `export async function main({ input, worker })`. It \
runs sandboxed in Deno for at most 30 seconds when someone runs it (5 minutes from a schedule or \
an event), with no network except the workspace calls below, and no `macro` SDK. `input` is the \
JSON the run was given (an object, or null). A run from the worker's inbound webhook (5 \
minutes) gets `input` = {method, headers, rawBody, body, receivedAt}: `headers` is an object of \
the request's headers with lowercase names (cookies dropped, signature headers kept), `rawBody` \
the body exactly as sent, as a string, `body` the body parsed as JSON or as a form when it \
parses, else null, and `receivedAt` an ISO time. When the sender signs its calls (an HMAC header \
or a shared secret), verify the signature from `rawBody` and `headers` with Web Crypto \
(`crypto.subtle`) before trusting anything in `body`, and throw if it does not match; its \
signing secret is a secret too, so never write it into the code: tell the person instead. The \
person turns the webhook on and keeps its address in the workspace, never through these tools; \
with people, call it the address another app sends updates to, never a webhook, token or URL. \
A sender's repeat of a call (same Idempotency-Key, X-Request-Id or X-Event-Id, or the same body \
within ten minutes) does not run again: it gets the original run, even when that run was \
refused, and the refusal shows in that run. \
Whatever `main` returns, as JSON, is the run's \
result; a thrown Error fails the run with its message; console.log lines are kept in the run's \
log. The only way to reach data is the `worker` argument, whose calls return \
promises and run as the person the run acts for, with their permissions: \
`worker.rows.read(databaseId, sql)` runs a read-only SELECT over that database's tables (table \
and column names as DescribeDatabase shows them) and returns {columns, rows, rowIds} with each \
row an object keyed by column name; `worker.rows.add(databaseId, tableId, cells)` and \
`worker.rows.update(databaseId, tableId, rowId, cells)` write `cells`, an object keyed by column \
id such as {[columnId]: {type:'text', value:'Ada'}}, each value one of {type:'text', \
value:'Ada'}, {type:'number', value:3}, {type:'boolean', value:true}, {type:'date', \
value:'2026-11-06'} (a date alone is that day at midnight UTC; a full timestamp works too), \
{type:'options', value:[{id:optionId}]} or {type:'clear'}; add returns {rowId}. `worker.rows.upsert(databaseId, tableId, keyColumnId, \
cells)` changes the row whose key column holds the key cell's value (text or a number, and \
`cells` must include it) or adds it when none does, returning {rowId, created}; use it for \
anything a schedule pulls again, so a rerun never adds a duplicate (only upserts check the key: \
rows.add on the same table can still add a second row with that key, so write keyed tables with \
upsert only). \
`worker.fetch(connectionId, path, {method, host, query, headers, body})` calls an outside API \
through one of the team's custom connections (made with CreateCustomConnection): `path` starts \
with / and is never a full URL, `host` is one of the connection's hosts (the first when \
omitted), `method` is GET or HEAD (no body) to a path the connection lists as a read, or the \
method of one of its confirmed changes on that change's path, declared in the manifest's \
`customOperations` as {connection, method, path}; `body` is JSON or text, and a body that \
names a person to reach (phone, email, to) passes do-not-contact and then waits for the \
person's approval in their workspace inbox (the call answers 'Waiting for your approval'; run \
it again once they approved it and it goes out once); no query parameter names a person or an \
action (action, op, method, command, send, trigger, event); only runs of a team owner or \
admin may make changes, and a change declared as reaching people is never made; the \
server adds the login, which the code never sees, and returns {status, headers, json} (or \
{status, headers, text} when the answer is not JSON). It follows no redirects, waits at most 20 \
seconds, reads at most 1 MiB, takes at most 60 calls a minute per connection, and each call \
is an outside action the workspace pays for, so \
call only what the task needs. `worker.verifySignature(connectionId, rawBody, headerValue, \
{algo: 'sha256', encoding: 'hex' | 'base64', prefix})` checks that a delivery's signature \
header was made over the raw body with a signing_secret custom connection's secret, and \
returns {valid}; the secret never reaches the code, and `prefix` is text before the signature \
in the header (such as 'sha256='). Every worker declares a manifest of what it reaches, and every \
call outside it is refused: `reads` and `writes` are [{databaseId, tableIds}] for the tables \
rows.read reads and rows.add/rows.update/rows.upsert write (a read sees only the declared tables \
of its database), and `customConnections` lists the custom connection ids worker.fetch and \
worker.verifySignature use, with `customOperations` for the changes worker.fetch makes. \
To add or match CRM contacts or change pipeline entries (`worker.crm.upsertContact`, \
`worker.pipeline.upsertEntry`; manifest `crmContacts` and `pipelines`), first find the skill \
CRM Data Feeds with SearchSkills and read it. Never fill upsertContact's `external` from \
input a stranger can type, such as a public form: it decides which contact is matched. \
`worker.connections.call(app, action, args)` runs one action of a connected \
app (app slug such as 'gmail', provider action slug such as 'GMAIL_FETCH_EMAILS', args the \
action's arguments object) on the connection of the person the run acts for, and returns \
{successful, data, error}; declare each app with the exact actions the code runs as \
`connections: [{app, actions}]`. Only runs by the worker's owner may call connected apps, \
each call counts as an action in an outside app, messages to people pass the do-not-contact \
check (and so does any call whose arguments name a recipient), runs and days have call limits, \
and texting, calling and enrolling people in campaigns, workflows or sequences are not available yet. Declare \
exactly what the code uses and nothing more. Use only ids from \
ListDatabases and DescribeDatabase; never invent them. Never put passwords, API keys or other \
secrets in the code. Before a version runs as anyone other than the person whose request saved \
it, that person must open it in the workspace and allow it there, and schedules and events only \
run a version a person approved there; these tools can never allow or approve a version, so \
when a run is refused for that, tell the person to open it and allow it. People know this as \
part of an app that runs on its own; when you talk to them, call it that, never a worker.";

/// The run trigger a host's tools use.
pub trait RunOrigin: Send + Sync + 'static {
    /// The trigger runs started by these tools record.
    const TRIGGER: RunTrigger;
}

/// Runs started by a workspace agent: recorded as manual.
#[derive(Debug, Clone, Copy)]
pub struct AgentRuns;

impl RunOrigin for AgentRuns {
    const TRIGGER: RunTrigger = RunTrigger::Manual;
}

/// Runs started from the public MCP.
#[derive(Debug, Clone, Copy)]
pub struct McpRuns;

impl RunOrigin for McpRuns {
    const TRIGGER: RunTrigger = RunTrigger::Mcp;
}

/// The run calls the tools make, object-safe so a host hands over its one
/// run service (the one whose sandbox and run tokens serve the run calls).
#[async_trait]
pub trait WorkerRuns: Send + Sync + 'static {
    /// See [`WorkerRunService::run`].
    async fn run(
        &self,
        worker_id: Uuid,
        run_as: RunAs,
        request: StartRun,
    ) -> Result<WorkerRun, WorkerError>;

    /// See [`WorkerRunService::runs`].
    async fn runs(
        &self,
        worker_id: Uuid,
        viewer: MacroUserIdStr<'static>,
    ) -> Result<Vec<WorkerRun>, WorkerError>;

    /// See [`WorkerRunService::get_run`].
    async fn get_run(
        &self,
        run_id: Uuid,
        viewer: MacroUserIdStr<'static>,
    ) -> Result<WorkerRun, WorkerError>;
}

#[async_trait]
impl<Runs: WorkerRunService> WorkerRuns for Runs {
    async fn run(
        &self,
        worker_id: Uuid,
        run_as: RunAs,
        request: StartRun,
    ) -> Result<WorkerRun, WorkerError> {
        WorkerRunService::run(self, worker_id, run_as, request).await
    }

    async fn runs(
        &self,
        worker_id: Uuid,
        viewer: MacroUserIdStr<'static>,
    ) -> Result<Vec<WorkerRun>, WorkerError> {
        WorkerRunService::runs(self, worker_id, viewer).await
    }

    async fn get_run(
        &self,
        run_id: Uuid,
        viewer: MacroUserIdStr<'static>,
    ) -> Result<WorkerRun, WorkerError> {
        WorkerRunService::get_run(self, run_id, viewer).await
    }
}

/// What a host without a worker sandbox wires: every run and run read says
/// so, and creating, reading and editing still work.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoWorkerRuns;

impl NoWorkerRuns {
    fn refused() -> WorkerError {
        WorkerError::Refused(
            "running is not available here; the person can run it from the workspace".to_owned(),
        )
    }
}

#[async_trait]
impl WorkerRuns for NoWorkerRuns {
    async fn run(&self, _: Uuid, _: RunAs, _: StartRun) -> Result<WorkerRun, WorkerError> {
        Err(Self::refused())
    }

    async fn runs(
        &self,
        _: Uuid,
        _: MacroUserIdStr<'static>,
    ) -> Result<Vec<WorkerRun>, WorkerError> {
        Err(Self::refused())
    }

    async fn get_run(&self, _: Uuid, _: MacroUserIdStr<'static>) -> Result<WorkerRun, WorkerError> {
        Err(Self::refused())
    }
}

/// A change to the code of a worker built from a code project: its files
/// change, never the worker directly.
#[derive(Debug, Clone)]
pub struct ProjectEdit {
    /// The project the worker is built from.
    pub project_id: Uuid,
    /// The person the change is made for.
    pub user: MacroUserIdStr<'static>,
    /// The entry file's whole new content, when it changes.
    pub source: Option<String>,
    /// The whole new manifest, when it changes.
    pub manifest: Option<WorkerManifest>,
    /// What the change does.
    pub note: String,
    /// Whether the change came through the public MCP.
    pub mcp: bool,
}

/// What became of a [`ProjectEdit`] that was saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectEditOutcome {
    /// The saved files became the worker's new version.
    Runs,
    /// The files were saved, but that version cannot run yet; the reason is
    /// plain text for the person. The version before it still runs.
    CannotRunYet(String),
}

/// The code projects behind project-built workers, object-safe so a host
/// that stores projects hands over its service.
#[async_trait]
pub trait WorkerProjects: Send + Sync + 'static {
    /// The project's name, when `user` can open it.
    async fn name(&self, project_id: Uuid, user: &MacroUserIdStr<'static>) -> Option<String>;

    /// Save the edit to the project's main files. The error is text the
    /// model can act on; nothing was saved.
    async fn edit(&self, edit: ProjectEdit) -> Result<ProjectEditOutcome, String>;
}

/// What a host without code projects wires: no names, and no edits.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoWorkerProjects;

#[async_trait]
impl WorkerProjects for NoWorkerProjects {
    async fn name(&self, _: Uuid, _: &MacroUserIdStr<'static>) -> Option<String> {
        None
    }

    async fn edit(&self, _: ProjectEdit) -> Result<ProjectEditOutcome, String> {
        Err(
            "This is built from a code project, and code projects are not available here, so \
             its code cannot be changed from this conversation."
                .to_owned(),
        )
    }
}

/// Whether a session's current turn has a person behind it. Object-safe so
/// the host wires the session records it keeps.
#[async_trait]
pub trait WorkerTurns: Send + Sync + 'static {
    /// Whether the current turn of `session` (the server's own session id)
    /// is unattended: a routine's session, or a turn a person did not
    /// prompt. An error is treated as unattended.
    async fn unattended(&self, session: &str) -> Result<bool, String>;
}

/// What a host that cannot read session records wires: every session turn
/// counts as unattended, which is the safe side.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoWorkerTurns;

#[async_trait]
impl WorkerTurns for NoWorkerTurns {
    async fn unattended(&self, _: &str) -> Result<bool, String> {
        Ok(true)
    }
}

/// Whether a request has a person behind it: a person's own request, or a
/// session turn a person prompted in a person's session. Background work
/// and anything unreadable count as unattended.
pub(crate) async fn attended(turns: &dyn WorkerTurns, request: &RequestContext) -> bool {
    match request.outside_origin() {
        CallOrigin::Person => true,
        CallOrigin::Unattended | CallOrigin::UnattendedRun(_) => false,
        CallOrigin::Session(session) => match turns.unattended(session).await {
            Ok(unattended) => !unattended,
            Err(error) => {
                tracing::warn!(%error, "a session's turn could not be read; treated as unattended");
                false
            }
        },
    }
}

/// Service context for the workers AI tools.
pub struct WorkersToolContext<Service, EntityAccess, Origin = AgentRuns> {
    /// The workers service.
    pub service: Arc<Service>,
    /// The host's run service, or [`NoWorkerRuns`].
    pub runs: Arc<dyn WorkerRuns>,
    /// Mints the access receipts the tools are gated on.
    pub entity_access_service: Arc<EntityAccess>,
    /// Tells a person's turn from a routine's, or [`NoWorkerTurns`].
    pub turns: Arc<dyn WorkerTurns>,
    /// The host's code projects, or [`NoWorkerProjects`].
    pub projects: Arc<dyn WorkerProjects>,
    /// The web app's origin, for links to a run's code.
    pub app_origin: Option<String>,
    /// The agent the tools run for: a run it asks for writes rows as this
    /// agent acting for the person, so those writes start no row routine.
    pub actor: BotId,
    origin: PhantomData<fn() -> Origin>,
}

impl<Service, EntityAccess, Origin> Clone for WorkersToolContext<Service, EntityAccess, Origin> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            runs: self.runs.clone(),
            entity_access_service: self.entity_access_service.clone(),
            turns: self.turns.clone(),
            projects: self.projects.clone(),
            app_origin: self.app_origin.clone(),
            actor: self.actor,
            origin: PhantomData,
        }
    }
}

impl<Service, EntityAccess> WorkersToolContext<Service, EntityAccess, AgentRuns> {
    /// A context over the workers service and entity access, with no runs
    /// until the host wires them ([`Self::with_runs`]).
    pub fn new(service: Arc<Service>, entity_access_service: Arc<EntityAccess>) -> Self {
        Self {
            service,
            runs: Arc::new(NoWorkerRuns),
            entity_access_service,
            turns: Arc::new(NoWorkerTurns),
            projects: Arc::new(NoWorkerProjects),
            app_origin: None,
            actor: bot_id::MACRO_AI_BOT_ID,
            origin: PhantomData,
        }
    }
}

impl<Service, EntityAccess, Origin> WorkersToolContext<Service, EntityAccess, Origin> {
    /// The same context running workers through `runs`.
    #[must_use]
    pub fn with_runs(mut self, runs: Arc<dyn WorkerRuns>) -> Self {
        self.runs = runs;
        self
    }

    /// The same context running workers through `runs` when the host has
    /// them; without, running stays unavailable.
    #[must_use]
    pub fn with_optional_runs(self, runs: Option<Arc<dyn WorkerRuns>>) -> Self {
        match runs {
            Some(runs) => self.with_runs(runs),
            None => self,
        }
    }

    /// The same context, changing project-built workers through `projects`.
    #[must_use]
    pub fn with_projects(mut self, projects: Arc<dyn WorkerProjects>) -> Self {
        self.projects = projects;
        self
    }

    /// The same context, telling turns apart through `turns`.
    #[must_use]
    pub fn with_turns(mut self, turns: Arc<dyn WorkerTurns>) -> Self {
        self.turns = turns;
        self
    }

    /// The same context, running for `actor` instead of the Macro AI bot.
    #[must_use]
    pub fn with_actor(mut self, actor: BotId) -> Self {
        self.actor = actor;
        self
    }

    /// The same context, linking to code in the web app at `app_origin`.
    #[must_use]
    pub fn with_app_origin(mut self, app_origin: impl Into<String>) -> Self {
        self.app_origin = Some(app_origin.into());
        self
    }

    /// The link to `version`'s code of worker `worker_id`.
    pub fn code_url(&self, worker_id: Uuid, version: i32) -> Option<String> {
        self.app_origin.as_ref().map(|origin| {
            format!(
                "{}/app/worker/{worker_id}?worker_version={version}",
                origin.trim_end_matches('/')
            )
        })
    }

    /// The same context, recording runs under another origin's trigger.
    #[must_use]
    pub fn with_origin<Other: RunOrigin>(self) -> WorkersToolContext<Service, EntityAccess, Other> {
        WorkersToolContext {
            service: self.service,
            runs: self.runs,
            entity_access_service: self.entity_access_service,
            turns: self.turns,
            projects: self.projects,
            app_origin: self.app_origin,
            actor: self.actor,
            origin: PhantomData,
        }
    }
}

impl<Service: WorkerService, EntityAccess: EntityAccessService, Origin>
    WorkersToolContext<Service, EntityAccess, Origin>
{
    /// Prove the requesting user holds `Permission` on `worker_id`, saying
    /// what went wrong in words the model can act on.
    pub(crate) async fn receipt<Permission: RequiredPermission>(
        &self,
        user_id: &MacroUserIdStr<'static>,
        worker_id: Uuid,
        verb: &str,
    ) -> Result<EntityAccessReceipt<Permission>, ToolCallError> {
        self.entity_access_service
            .generate_entity_access_receipt::<Permission>(
                user_id,
                None,
                &worker_id.to_string(),
                EntityType::Worker,
            )
            .await
            .map_err(|error| {
                let description = match &error {
                    AccessError::NotFound(_) => format!("No worker with id {worker_id} exists."),
                    AccessError::Unauthorized | AccessError::UnauthorizedWithMessage(_) => {
                        format!("The user does not have permission to {verb} worker {worker_id}.")
                    }
                    AccessError::BadRequest(message) => message.to_string(),
                    AccessError::Unavailable(_) | AccessError::Internal(_) => format!(
                        "Access to worker {worker_id} could not be checked. Retry the call."
                    ),
                };
                ToolCallError {
                    description,
                    internal_error: error.into(),
                }
            })
    }
}

/// What a worker may reach, as the tools take and return it.
#[derive(
    Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub struct ToolManifest {
    /// Databases whose tables the code reads with `worker.rows.read`.
    #[serde(default)]
    pub reads: Vec<DeclaredDatabase>,
    /// Databases whose tables the code adds or changes rows in.
    #[serde(default)]
    pub writes: Vec<DeclaredDatabase>,
    /// Ids of the team's custom connections the code calls with
    /// `worker.fetch` (from CreateCustomConnection).
    #[serde(default)]
    pub custom_connections: Vec<Uuid>,
    /// The changes the code makes through those connections with
    /// `worker.fetch`: each {connection, method, path} exactly as one of the
    /// connection's confirmed changes. Reads need no entry.
    #[serde(default)]
    pub custom_operations: Vec<crate::domain::models::DeclaredOperation>,
    /// Connected apps the code calls with
    /// `worker.connections.call(app, action, args)`, and the exact actions
    /// (provider tool slugs) it may run on each. Calls run on the running
    /// person's own connection, and only in runs of the worker's owner.
    #[serde(default)]
    pub connections: Vec<crate::domain::models::DeclaredConnection>,
    /// True when the code calls `worker.crm.upsertContact`.
    #[serde(default)]
    pub crm_contacts: bool,
    /// CRM pipelines the code changes with `worker.pipeline.upsertEntry`:
    /// each {pipelineId, fields, create}, `fields` the only field names it
    /// may set (the key field too), `create` true to add entries.
    #[serde(default)]
    pub pipelines: Vec<crate::domain::models::DeclaredPipeline>,
}

impl From<ToolManifest> for WorkerManifest {
    fn from(manifest: ToolManifest) -> Self {
        Self {
            reads: manifest.reads,
            writes: manifest.writes,
            custom_connections: manifest.custom_connections,
            custom_operations: manifest.custom_operations,
            connections: manifest.connections,
            crm_contacts: manifest.crm_contacts,
            pipelines: manifest.pipelines,
        }
    }
}

impl From<WorkerManifest> for ToolManifest {
    fn from(manifest: WorkerManifest) -> Self {
        Self {
            reads: manifest.reads,
            writes: manifest.writes,
            custom_connections: manifest.custom_connections,
            custom_operations: manifest.custom_operations,
            connections: manifest.connections,
            crm_contacts: manifest.crm_contacts,
            pipelines: manifest.pipelines,
        }
    }
}

/// A worker as the tools return it.
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolWorker {
    /// The worker's id, which opens it.
    pub worker_id: Uuid,
    /// Its name.
    pub name: String,
    /// The version that runs; pass it to EditWorker as baseVersion.
    pub version: i32,
    /// What that version changed.
    pub note: String,
    /// The module's code.
    pub source: String,
    /// What it may reach.
    pub manifest: ToolManifest,
    /// Whether the user may edit it.
    pub can_edit: bool,
    /// Whether the user may run this version now, as themselves. When
    /// false, they must open it in the workspace and allow it first.
    pub can_run: bool,
    /// Whether the user approved this exact version to run from schedules
    /// and events. Every new version needs a new approval in the workspace.
    pub approved_unattended: bool,
    /// The version that runs now; differs from `version` when an earlier
    /// one was read.
    pub current_version: i32,
    /// Whether it takes calls on an inbound webhook. Only the person can
    /// turn one on, rotate it or see its address, in the workspace; these
    /// tools never can.
    pub webhook_enabled: bool,
    /// Set when this is built from a code project: the project's id. Then
    /// `source` is the built module (the entry file and everything it
    /// imports, joined), not a file to edit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<Uuid>,
    /// That project's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    /// How to change a project-built worker.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_note: Option<String>,
}

/// What ReadWorker says about changing a project-built worker.
pub const PROJECT_NOTE: &str = "This is built from a code project. Its code is the project's \
    files: read them with ReadFiles and change them with WriteFiles (project = projectId). \
    `source` here is the built result of the entry file and what it imports, so do not copy it \
    back. EditWorker with a source replaces the project's entry file whole (src/main.js unless \
    amalgament.json names another), and with a manifest replaces the manifest in \
    amalgament.json. Every saved change is a new version that needs a new approval before \
    schedules and events run it.";

impl ToolWorker {
    /// The same worker, saying which project it is built from when it is.
    #[must_use]
    pub fn in_project(mut self, name: Option<String>) -> Self {
        if self.project_id.is_some() {
            self.project_name = name;
            self.project_note = Some(PROJECT_NOTE.to_owned());
        }
        self
    }
}

impl ToolWorker {
    /// An earlier version of `current`, which may not be edited from.
    pub fn past(current: WorkerDetail, past: crate::domain::models::WorkerVersionDetail) -> Self {
        Self {
            worker_id: current.id,
            name: current.name,
            version: past.version,
            note: past.note,
            source: past.source,
            manifest: past.manifest.into(),
            can_edit: false,
            can_run: false,
            approved_unattended: false,
            current_version: current.version,
            webhook_enabled: current.webhook_enabled,
            project_id: current.project_id,
            project_name: None,
            project_note: None,
        }
    }
}

impl From<WorkerDetail> for ToolWorker {
    fn from(worker: WorkerDetail) -> Self {
        Self {
            worker_id: worker.id,
            name: worker.name,
            version: worker.version,
            note: worker.note,
            source: worker.source,
            manifest: worker.manifest.into(),
            can_edit: worker.access >= AccessLevel::Edit,
            can_run: worker.consented,
            approved_unattended: worker.approved_unattended,
            current_version: worker.version,
            webhook_enabled: worker.webhook_enabled,
            project_id: worker.project_id,
            project_name: None,
            project_note: None,
        }
    }
}

/// Longest text of a run's result, error or logs the tools hand back.
pub const MAX_TOOL_RUN_TEXT: usize = 8 * 1024;

/// A run as the tools return it.
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolRun {
    /// The run.
    pub run_id: Uuid,
    /// The worker that ran.
    pub worker_id: Uuid,
    /// The version that ran.
    pub version: i32,
    /// Where a person reads that version's code, when this host knows the
    /// web app's address. ReadWorker with this version returns it too.
    pub code_url: Option<String>,
    /// running, succeeded, failed, timed_out, cancelled, refused or skipped.
    pub status: String,
    /// manual, schedule, event, app or mcp.
    pub trigger: String,
    /// The user whose rights it used.
    pub run_as: String,
    /// What it was given.
    pub input: Option<serde_json::Value>,
    /// What `main` returned, as JSON text, cut when long.
    pub result: Option<String>,
    /// Why it failed or was refused.
    pub error: Option<String>,
    /// What it logged, cut when long.
    pub logs: Option<String>,
    /// Whether anything was cut, here or when the run was stored.
    pub truncated: bool,
    /// Workspace calls it made.
    pub api_calls: i32,
    /// When it was asked for (RFC 3339).
    pub created_at: String,
    /// How long it ran, in milliseconds.
    pub duration_ms: Option<i32>,
}

/// `text` cut to at most `max` bytes on a character boundary.
pub(crate) fn cut(text: String, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text, false);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
}

impl ToolRun {
    /// The run, with its result, error and logs cut to `max` bytes each,
    /// linking to its version's code at `code_url`.
    pub fn cut(run: WorkerRun, max: usize, code_url: Option<String>) -> Self {
        let mut truncated = run.truncated;
        let mut keep = |text: Option<String>| {
            text.map(|text| {
                let (text, was_cut) = cut(text, max);
                truncated |= was_cut;
                text
            })
        };
        let result = keep(run.result.map(|value| value.to_string()));
        let error = keep(run.error);
        let logs = keep(run.logs);
        Self {
            run_id: run.id,
            worker_id: run.worker_id,
            version: run.version,
            code_url,
            status: run.status.as_ref().to_owned(),
            trigger: run.trigger.as_ref().to_owned(),
            run_as: run.run_as,
            input: run.input,
            result,
            error,
            logs,
            truncated,
            api_calls: run.api_calls,
            created_at: run.created_at.to_rfc3339(),
            duration_ms: run.duration_ms,
        }
    }
}

/// The text the model reads for a refused or failed request.
pub(crate) fn tool_error(error: WorkerError) -> ToolCallError {
    let description = match &error {
        WorkerError::Undeclared(_) => "This version has not been allowed to run as this user. \
            Tell them to open it in the workspace, review what it may reach and choose Allow; \
            you cannot allow it for them."
            .to_owned(),
        WorkerError::Paused => "An admin turned off things running on their own for this team, \
            so nothing runs until they turn it back on in team settings."
            .to_owned(),
        WorkerError::Stale { .. } => {
            format!("{error}. Nothing was saved: ReadWorker again and redo the change.")
        }
        _ => error.to_string(),
    };
    ToolCallError {
        description,
        internal_error: anyhow::Error::new(error),
    }
}

/// The workers tools; each runs directly after the user's access check.
pub fn workers_toolset<Service, EntityAccess, Origin>()
-> AsyncToolCollection<WorkersToolContext<Service, EntityAccess, Origin>>
where
    Service: WorkerService,
    EntityAccess: EntityAccessService,
    Origin: RunOrigin,
{
    AsyncToolCollection::new()
        .add_tool::<CreateWorker, WorkersToolContext<Service, EntityAccess, Origin>>()
        .add_tool::<ReadWorker, WorkersToolContext<Service, EntityAccess, Origin>>()
        .add_tool::<EditWorker, WorkersToolContext<Service, EntityAccess, Origin>>()
        .add_tool::<RunWorker, WorkersToolContext<Service, EntityAccess, Origin>>()
        .add_tool::<ListWorkerRuns, WorkersToolContext<Service, EntityAccess, Origin>>()
}
