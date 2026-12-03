//! What the workers service needs from storage, and what it offers.

use entity_access::domain::models::{
    EditAccessLevel, EntityAccessReceipt, OwnerAccessLevel, ViewAccessLevel,
};
use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;

use super::models::{
    CreateWorker, ProjectVersion, ProjectWorkerVersion, UpdateWorker, VersionOrigin, Worker,
    WorkerConsent, WorkerControls, WorkerDetail, WorkerError, WorkerSendLimit, WorkerSharing,
    WorkerSummary, WorkerVersion, WorkerVersionDetail, WorkerVersionSummary,
};

/// A stored worker with its current sharing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredWorker {
    /// The worker.
    pub worker: Worker,
    /// Whether its team holds a grant on it.
    pub sharing: WorkerSharing,
    /// The code project it is built from, if any.
    pub project_id: Option<Uuid>,
    /// Whether it has a live inbound webhook.
    pub webhook: bool,
}

/// Worker persistence. Grants live in `entity_access`, written in the same
/// transaction as the worker row.
pub trait WorkerRepo: Send + Sync + 'static {
    /// The adapter's error.
    type Err: std::error::Error + Send + Sync + 'static;

    /// Store a new worker with its first version, its owner grant and, when
    /// shared, its team grant.
    fn create(
        &self,
        worker: &Worker,
        first: &WorkerVersion,
        sharing: WorkerSharing,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// One worker, or `None` when it does not exist.
    fn get(&self, id: Uuid)
    -> impl Future<Output = Result<Option<StoredWorker>, Self::Err>> + Send;

    /// One version of a worker, or `None` when it does not exist.
    fn get_version(
        &self,
        id: Uuid,
        version: i32,
    ) -> impl Future<Output = Result<Option<WorkerVersion>, Self::Err>> + Send;

    /// The workers among `ids` that exist.
    fn list(&self, ids: &[Uuid]) -> impl Future<Output = Result<Vec<Worker>, Self::Err>> + Send;

    /// Every version of a worker, newest first.
    fn list_versions(
        &self,
        id: Uuid,
    ) -> impl Future<Output = Result<Vec<WorkerVersion>, Self::Err>> + Send;

    /// Save `version` as the worker's next one, but only while the worker
    /// is still at `version.version - 1`; false when it moved on or is gone.
    fn add_version(
        &self,
        id: Uuid,
        version: &WorkerVersion,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Store a new worker built from code project `project_id`, with its
    /// first version and where that version came from, and its owner grant.
    fn create_for_project(
        &self,
        worker: &Worker,
        first: &WorkerVersion,
        project_id: Uuid,
        origin: &VersionOrigin,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// [`Self::add_version`] for a version built from a code project,
    /// recording where it came from in the same transaction.
    fn add_project_version(
        &self,
        id: Uuid,
        version: &WorkerVersion,
        origin: &VersionOrigin,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// The worker built from code project `project_id`, if one exists.
    fn worker_of_project(
        &self,
        project_id: Uuid,
    ) -> impl Future<Output = Result<Option<Uuid>, Self::Err>> + Send;

    /// Whether code project `project_id` was deleted (and not restored). Its
    /// worker then starts no new run.
    fn project_deleted(
        &self,
        project_id: Uuid,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Where `version` of a worker came from, when it was built from a code
    /// project.
    fn version_origin(
        &self,
        id: Uuid,
        version: i32,
    ) -> impl Future<Output = Result<Option<VersionOrigin>, Self::Err>> + Send;

    /// Rename the worker; false when it is gone.
    fn rename(&self, id: Uuid, name: &str) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// The worker's daily send limit; `None` when it is gone.
    fn send_limit(&self, id: Uuid) -> impl Future<Output = Result<Option<i32>, Self::Err>> + Send;

    /// Set the worker's daily send limit (already checked to be in range);
    /// false when it is gone.
    fn set_send_limit(
        &self,
        id: Uuid,
        limit: i32,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Grant or revoke the team's use of the worker.
    fn set_sharing(
        &self,
        id: Uuid,
        team_id: Uuid,
        sharing: WorkerSharing,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Delete the worker, its versions, runs, grants and consents; false
    /// when it was already gone.
    fn delete(&self, id: Uuid) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// What `user` last allowed for the worker, if anything.
    fn get_consent(
        &self,
        id: Uuid,
        user: &MacroUserIdStr<'_>,
    ) -> impl Future<Output = Result<Option<WorkerConsent>, Self::Err>> + Send;

    /// Record what `user` allowed for the worker, replacing what they
    /// allowed before.
    fn set_consent(
        &self,
        id: Uuid,
        user: &MacroUserIdStr<'_>,
        consent: &WorkerConsent,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Whether the team stopped its workers.
    fn paused(&self, team_id: Uuid) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Stop or restart every worker of the team.
    fn set_paused(
        &self,
        team_id: Uuid,
        paused: bool,
        by: &MacroUserIdStr<'_>,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Whether `database` belongs to `team`: its owner is on that team and
    /// it is not in the trash.
    fn database_on_team(
        &self,
        database: Uuid,
        team: Uuid,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Whether `user` is an Amalgament support seat.
    fn is_support_seat(
        &self,
        user: &MacroUserIdStr<'_>,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;
}

/// The workers use cases. Every method on one worker takes the receipt its
/// access check minted, at the level the use case needs.
pub trait WorkerService: Send + Sync + 'static {
    /// Create a worker owned by `creator`, on the creator's team.
    fn create(
        &self,
        creator: MacroUserIdStr<'static>,
        request: CreateWorker,
    ) -> impl Future<Output = Result<WorkerDetail, WorkerError>> + Send;

    /// Open a worker at its current version.
    fn get(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
    ) -> impl Future<Output = Result<WorkerDetail, WorkerError>> + Send;

    /// Rename a worker, save a new version of its code, or (owner only)
    /// change its sharing.
    fn update(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        request: UpdateWorker,
    ) -> impl Future<Output = Result<WorkerDetail, WorkerError>> + Send;

    /// A worker's version history, newest first.
    fn versions(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
    ) -> impl Future<Output = Result<Vec<WorkerVersionSummary>, WorkerError>> + Send;

    /// One version with its code, such as the one a run used.
    fn version(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        version: i32,
    ) -> impl Future<Output = Result<WorkerVersionDetail, WorkerError>> + Send;

    /// Bring back an earlier version, saved as a new one.
    fn restore(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        version: i32,
    ) -> impl Future<Output = Result<WorkerDetail, WorkerError>> + Send;

    /// Delete a worker.
    fn delete(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
    ) -> impl Future<Output = Result<(), WorkerError>> + Send;

    /// The workers `user` can open on their team.
    fn list(
        &self,
        user: MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<Vec<WorkerSummary>, WorkerError>> + Send;

    /// Record that the viewer allows `version`'s manifest, which must be the
    /// current version's, and, when `unattended`, approves that version to
    /// run unattended as them.
    fn consent(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        version: i32,
        unattended: bool,
    ) -> impl Future<Output = Result<WorkerDetail, WorkerError>> + Send;

    /// Whether `user` is a support seat, which never runs workers on its own
    /// as anyone's routine or unattended turn.
    fn support_seat(
        &self,
        user: MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<bool, WorkerError>> + Send;

    /// The worker's daily send limit (anyone who can open it).
    fn send_limit(
        &self,
        _receipt: EntityAccessReceipt<ViewAccessLevel>,
    ) -> impl Future<Output = Result<WorkerSendLimit, WorkerError>> + Send {
        async { Err(WorkerError::NotFound) }
    }

    /// Set the worker's daily send limit, from 1 to
    /// [`crate::domain::run::models::WORKER_SENDS_PER_DAY_CEILING`] (owner
    /// only; hosts accept it only from the owner's own session).
    fn set_send_limit(
        &self,
        _receipt: EntityAccessReceipt<OwnerAccessLevel>,
        _limit: i32,
    ) -> impl Future<Output = Result<WorkerSendLimit, WorkerError>> + Send {
        async { Err(WorkerError::NotFound) }
    }

    /// The caller's team's worker switch.
    fn controls(
        &self,
        user: MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<WorkerControls, WorkerError>> + Send;

    /// Stop or restart every worker of the caller's team (team owners and
    /// admins).
    fn set_controls(
        &self,
        user: MacroUserIdStr<'static>,
        controls: WorkerControls,
    ) -> impl Future<Output = Result<WorkerControls, WorkerError>> + Send;
}

/// Workers built from code projects. A host that stores projects calls this
/// after every change to a project's main files; nothing else creates or
/// changes such a worker's code.
pub trait ProjectWorkerService: Send + Sync + 'static {
    /// Save a built project version as the next version of the project's
    /// worker, creating the worker when the project's creator saves it the
    /// first time. The manifest is checked exactly as a worker edit's is,
    /// against what the author can open; unknown manifest fields are
    /// refused. Refusals are [`WorkerError::Invalid`] with a reason a person
    /// can read, and leave the worker as it was.
    fn materialize(
        &self,
        version: ProjectVersion,
    ) -> impl Future<Output = Result<ProjectWorkerVersion, WorkerError>> + Send;

    /// Whether `user` may change what the project runs: its creator until
    /// its worker exists, then whoever may edit that worker.
    fn may_change(
        &self,
        project_id: Uuid,
        project_creator: &str,
        user: &str,
    ) -> impl Future<Output = Result<bool, WorkerError>> + Send;

    /// The worker built from `project_id`, if one exists.
    fn project_worker(
        &self,
        project_id: Uuid,
    ) -> impl Future<Output = Result<Option<Uuid>, WorkerError>> + Send;
}

/// The manifest check's view of the workspace: what a saver can open.
pub use workspace_apps::domain::ports::AppData as WorkerData;
