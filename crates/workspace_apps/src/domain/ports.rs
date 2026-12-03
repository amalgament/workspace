//! What the apps service needs from storage, and what it offers.

use bot_id::BotId;
use entity_access::domain::models::{
    AccessLevel, EditAccessLevel, EntityAccessReceipt, OwnerAccessLevel, ViewAccessLevel,
};
use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;
use workspace_query::QueryResult;

use super::models::{
    AddAppRow, App, AppActionRun, AppActions, AppBridgeCapability, AppDataError, AppDetail,
    AppError, AppManifest, AppOutline, AppRowWritten, AppRows, AppSharing, AppSummary, AppVersion,
    AppVersionSummary, AppViewer, ApproveDataShare, ChannelShare, ChannelSharing, CreateApp,
    DataShareLevel, DataShareRequest, DataShareSkip, DatabaseOwner, NewAppTask, OpenableDatabase,
    ReadAppRows, RowWrite, RunAppAction, SharedDatabase, TableSample, UpdateApp, UpdateAppRow,
};

/// What a channel share did, decided and written in one transaction.
#[derive(Debug, Clone, PartialEq)]
pub enum ChannelShareWrite {
    /// The app is gone or in the trash; nothing was written.
    Gone,
    /// The app has no team, so it is its owner's alone; nothing was written.
    NoTeam,
    /// This channel is not one the owner is in with only the app's team;
    /// nothing was written.
    ChannelRefused(Uuid),
    /// The grants were written: each granted channel and what happened to
    /// each database the current version declares.
    Shared(Vec<(Uuid, SharedDatabase)>),
}

/// A stored app with its current sharing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredApp {
    /// The app.
    pub app: App,
    /// Whether its team holds a grant on it.
    pub sharing: AppSharing,
}

/// App persistence. Grants live in `entity_access`, written in the same
/// transaction as the app row.
pub trait AppRepo: Send + Sync + 'static {
    /// The adapter's error.
    type Err: std::error::Error + Send + Sync + 'static;

    /// Store a new app with its first version, its owner grant and, when
    /// shared, its team grant.
    fn create(
        &self,
        app: &App,
        first: &AppVersion,
        sharing: AppSharing,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// One app, or `None` when it does not exist or is in the trash.
    fn get(&self, id: Uuid) -> impl Future<Output = Result<Option<StoredApp>, Self::Err>> + Send;

    /// One version of an app, or `None` when it does not exist.
    fn get_version(
        &self,
        id: Uuid,
        version: i32,
    ) -> impl Future<Output = Result<Option<AppVersion>, Self::Err>> + Send;

    /// The apps among `ids` that exist and are not in the trash.
    fn list(&self, ids: &[Uuid]) -> impl Future<Output = Result<Vec<App>, Self::Err>> + Send;

    /// Every version of an app, newest first.
    fn list_versions(
        &self,
        id: Uuid,
    ) -> impl Future<Output = Result<Vec<AppVersion>, Self::Err>> + Send;

    /// Save `version` as the app's next one, but only while the app is still
    /// at `version.version - 1`; false when it moved on or is gone.
    fn add_version(
        &self,
        id: Uuid,
        version: &AppVersion,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Share the app with channels (or stop) as its owner `owner`, in one
    /// transaction that holds the app's row lock, so no edit can change the
    /// manifest under it. Inside it: each granted channel is locked and
    /// checked (the owner in it, every member on the app's team), the app's
    /// channel grants are written, and each database the current version
    /// declares is shared with each granted channel at the level it needs,
    /// raised and never lowered, where `owner` owns it. Any refusal writes
    /// nothing.
    fn share_with_channels(
        &self,
        id: Uuid,
        owner: &MacroUserIdStr<'_>,
        shares: &[ChannelShare],
    ) -> impl Future<Output = Result<ChannelShareWrite, Self::Err>> + Send;

    /// How many channels the app is shared with directly (a person's DM
    /// counts as one), for the owner's sharing summary.
    fn channel_share_count(&self, id: Uuid) -> impl Future<Output = Result<u32, Self::Err>> + Send;

    /// Move the app to the trash, or bring it back; false when there is no
    /// such app or it was already where it is asked to go.
    fn set_trashed(
        &self,
        id: Uuid,
        trashed: bool,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Rename the app; false when it is gone.
    fn rename(&self, id: Uuid, name: &str) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Grant or revoke the team's use of the app.
    fn set_sharing(
        &self,
        id: Uuid,
        team_id: Uuid,
        sharing: AppSharing,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Who owns database `database`, with their name and whether they are
    /// on team `team_id`; `None` when it is gone.
    fn database_owner(
        &self,
        database: Uuid,
        team_id: Uuid,
    ) -> impl Future<Output = Result<Option<DatabaseOwner>, Self::Err>> + Send;

    /// The level of `team_id`'s direct grant on database `database`, if it
    /// holds one.
    fn database_team_level(
        &self,
        database: Uuid,
        team_id: Uuid,
    ) -> impl Future<Output = Result<Option<AccessLevel>, Self::Err>> + Send;

    /// `user`'s display name, when they set one.
    fn user_name(
        &self,
        _user: &MacroUserIdStr<'_>,
    ) -> impl Future<Output = Result<Option<String>, Self::Err>> + Send {
        async { Ok(None) }
    }

    /// Delete the app, its versions, its grants and its consents; false
    /// when it was already gone.
    fn delete(&self, id: Uuid) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// The manifest rights `user` last allowed for the app, if any.
    fn get_consent(
        &self,
        id: Uuid,
        user: &MacroUserIdStr<'_>,
    ) -> impl Future<Output = Result<Option<AppManifest>, Self::Err>> + Send;

    /// Record that `user` allowed these manifest rights for the app,
    /// replacing what they allowed before.
    fn set_consent(
        &self,
        id: Uuid,
        user: &MacroUserIdStr<'_>,
        rights: &AppManifest,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;
}

/// The workspace data an app declares, as the apps service needs it.
pub trait AppData: Send + Sync + 'static {
    /// The databases `user` can open, with their tables.
    fn openable_databases(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<Vec<OpenableDatabase>, rootcause::Report>> + Send;

    /// Run one `SELECT`, as `user`, that sees only `tables` of `database`.
    fn read_rows(
        &self,
        user: &MacroUserIdStr<'static>,
        database: Uuid,
        tables: &[Uuid],
        sql: &str,
    ) -> impl Future<Output = Result<AppRows, AppDataError>> + Send;

    /// Write one row of `database` as `user`, under their own edit access;
    /// answers the row an add created. `acting_bot` is the agent writing
    /// for `user`, if one asked for the write (a worker run an agent
    /// started): the write is then that agent's, acting for them.
    fn write_row(
        &self,
        user: &MacroUserIdStr<'static>,
        acting_bot: Option<BotId>,
        database: Uuid,
        write: RowWrite,
    ) -> impl Future<Output = Result<Option<Uuid>, AppDataError>> + Send;

    /// Each of `tables` (database, table) as an app reads it: its columns
    /// and one row, read as `user`, in the labeled or raw cell shape. A
    /// table that cannot be read says why in its sample. A host without
    /// databases samples nothing.
    fn sample_tables(
        &self,
        _user: &MacroUserIdStr<'static>,
        _tables: &[(Uuid, Uuid)],
        _labeled: bool,
    ) -> impl Future<Output = Result<Vec<TableSample>, AppDataError>> + Send {
        async { Ok(Vec::new()) }
    }

    /// Whether `user` may change rows of `database`, so may declare that an
    /// app writes it. A host without databases says no.
    fn can_edit_database(
        &self,
        _user: &MacroUserIdStr<'static>,
        _database: Uuid,
    ) -> impl Future<Output = Result<bool, AppDataError>> + Send {
        async { Ok(false) }
    }

    /// Share `database` with its owner's team at `level`, as `user`, who
    /// must own it. Called only to raise the team's grant, never to lower
    /// it. A host without databases shares nothing.
    fn share_database_with_team(
        &self,
        _user: &MacroUserIdStr<'static>,
        _database: Uuid,
        _level: DataShareLevel,
    ) -> impl Future<Output = Result<(), DataShareSkip>> + Send {
        async { Err(DataShareSkip::Unavailable) }
    }

    /// The rows of `table` in `database` whose `column` holds exactly `key`,
    /// oldest first, read as `user`. A host that cannot look rows up by a
    /// cell refuses.
    fn rows_with_key(
        &self,
        _user: &MacroUserIdStr<'static>,
        _database: Uuid,
        _table: Uuid,
        _column: Uuid,
        _key: &models_databases::CellValue,
    ) -> impl Future<Output = Result<Vec<Uuid>, AppDataError>> + Send {
        async {
            Err(AppDataError::Refused(
                "upserting rows is not available here".to_owned(),
            ))
        }
    }

    /// Delete `rows` of `table` in `database` as `user`, under their own
    /// edit access; answers how many were deleted. Only test runs call it,
    /// for the rows they added. A host without databases refuses.
    fn delete_rows(
        &self,
        _user: &MacroUserIdStr<'static>,
        _database: Uuid,
        _table: Uuid,
        _rows: &[Uuid],
    ) -> impl Future<Output = Result<usize, AppDataError>> + Send {
        async {
            Err(AppDataError::Refused(
                "deleting rows is not available here".to_owned(),
            ))
        }
    }
}

/// Asks a database's owner to share it with the team, for a team app a
/// teammate saved that uses it.
pub trait DataShareRequests: Send + Sync + 'static {
    /// Ask `request.owner`, through their inbox, with a one-click share.
    /// False when this host cannot ask anyone.
    fn ask_owner(
        &self,
        request: DataShareRequest,
    ) -> impl Future<Output = Result<bool, rootcause::Report>> + Send;
}

/// For hosts that cannot notify anyone: nobody is asked, and the database
/// is reported as only its owner can share it.
#[derive(Debug, Clone, Copy)]
pub struct NoDataShareRequests;

impl DataShareRequests for NoDataShareRequests {
    async fn ask_owner(&self, _request: DataShareRequest) -> Result<bool, rootcause::Report> {
        Ok(false)
    }
}

/// How often a viewer may run an app's queries and row reads and writes.
/// Every call asks first, so a running app cannot hammer the workspace on
/// its viewer's behalf.
pub trait QueryRateLimit: Send + Sync + 'static {
    /// Whether `viewer` may run another query of `app` now; counts the run.
    fn admit(
        &self,
        viewer: &MacroUserIdStr<'_>,
        app: Uuid,
    ) -> impl Future<Output = Result<bool, rootcause::Report>> + Send;
}

/// For hosts that never run app queries, such as the AI tools: every run is
/// refused, so a host that forgets to wire a real limit fails closed.
#[derive(Debug, Clone, Copy)]
pub struct NoQueryRuns;

impl QueryRateLimit for NoQueryRuns {
    async fn admit(
        &self,
        _viewer: &MacroUserIdStr<'_>,
        _app: Uuid,
    ) -> Result<bool, rootcause::Report> {
        Ok(false)
    }
}

type AdmitFuture =
    std::pin::Pin<Box<dyn Future<Output = Result<bool, rootcause::Report>> + Send>>;

/// A [`QueryRateLimit`] a host hands to a crate that cannot name its type,
/// such as the AI tool hosts, which take the shared Redis limit from the
/// service that runs them, so every process counts the same 120 calls.
#[derive(Clone)]
pub struct DynQueryRateLimit(
    std::sync::Arc<dyn Fn(MacroUserIdStr<'static>, Uuid) -> AdmitFuture + Send + Sync>,
);

impl DynQueryRateLimit {
    /// The limit `limit` keeps.
    pub fn new<Limit: QueryRateLimit>(limit: Limit) -> Self {
        let limit = std::sync::Arc::new(limit);
        Self(std::sync::Arc::new(move |viewer, app| {
            let limit = limit.clone();
            Box::pin(async move { limit.admit(&viewer, app).await })
        }))
    }
}

impl std::fmt::Debug for DynQueryRateLimit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("DynQueryRateLimit")
    }
}

impl QueryRateLimit for DynQueryRateLimit {
    async fn admit(
        &self,
        viewer: &MacroUserIdStr<'_>,
        app: Uuid,
    ) -> Result<bool, rootcause::Report> {
        let viewer = MacroUserIdStr::try_from(viewer.as_ref().to_owned())
            .map_err(|_| rootcause::report!("app viewer id is not a user id"))?;
        (self.0)(viewer, app).await
    }
}

/// An in-process limit for hosts without the shared Redis one, such as the
/// AI tool hosts, which run an app's actions and queries for RunAppAction:
/// the same 120 calls per viewer per app per minute, counted per process.
#[derive(Debug, Default)]
pub struct LocalQueryRateLimit {
    windows: std::sync::Mutex<std::collections::HashMap<(String, Uuid), (std::time::Instant, u32)>>,
}

/// Most calls one viewer makes to one app per window, in every host.
pub const LOCAL_RUNS_PER_WINDOW: u32 = 120;
/// That window.
pub const LOCAL_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

impl QueryRateLimit for LocalQueryRateLimit {
    async fn admit(
        &self,
        viewer: &MacroUserIdStr<'_>,
        app: Uuid,
    ) -> Result<bool, rootcause::Report> {
        let now = std::time::Instant::now();
        let mut windows = self
            .windows
            .lock()
            .map_err(|_| rootcause::report!("app rate limit lock poisoned"))?;
        windows.retain(|_, (start, _)| now.duration_since(*start) < LOCAL_WINDOW);
        let (_, count) = windows
            .entry((viewer.as_ref().to_owned(), app))
            .or_insert((now, 0));
        if *count >= LOCAL_RUNS_PER_WINDOW {
            return Ok(false);
        }
        *count += 1;
        Ok(true)
    }
}

/// Creates the tasks app actions make, as the viewer.
pub trait AppTasks: Send + Sync + 'static {
    /// Create `task` as `user`; answers its document id.
    fn create_task(
        &self,
        user: &MacroUserIdStr<'static>,
        task: NewAppTask,
    ) -> impl Future<Output = Result<String, AppDataError>> + Send;
}

/// For hosts that cannot create tasks: every createTask action is refused.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoAppTasks;

impl AppTasks for NoAppTasks {
    async fn create_task(
        &self,
        _user: &MacroUserIdStr<'static>,
        _task: NewAppTask,
    ) -> Result<String, AppDataError> {
        Err(AppDataError::Refused(
            "Creating tasks from an app is not available here.".to_owned(),
        ))
    }
}

/// The apps use cases. Every method takes the receipt its access check
/// minted, at the level the use case needs.
pub trait AppService: Send + Sync + 'static {
    /// Create an app owned by `creator`, on the creator's team.
    fn create(
        &self,
        creator: MacroUserIdStr<'static>,
        request: CreateApp,
    ) -> impl Future<Output = Result<AppDetail, AppError>> + Send;

    /// Open an app at its current version.
    fn get(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
    ) -> impl Future<Output = Result<AppDetail, AppError>> + Send;

    /// Rename an app, save a new version of its code, or (owner only)
    /// change its sharing.
    fn update(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        request: UpdateApp,
    ) -> impl Future<Output = Result<AppDetail, AppError>> + Send;

    /// An app's version history, newest first.
    fn versions(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
    ) -> impl Future<Output = Result<Vec<AppVersionSummary>, AppError>> + Send;

    /// Bring back an earlier version, saved as a new one. With
    /// `base_version`, nothing is restored unless the app is still at that
    /// version when the restore is saved (the same compare-and-swap an edit
    /// uses), so a restore never lands on top of newer work.
    fn restore(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        version: i32,
        base_version: Option<i32>,
    ) -> impl Future<Output = Result<AppDetail, AppError>> + Send;

    /// Share the app with channels, or stop sharing it (owner only): a
    /// direct message shares it with that one teammate, who then finds it in
    /// their sidebar. Each database the current version declares is shared
    /// with the channel too, as far as the owner can share it, never lowering
    /// a grant the channel already holds.
    fn share_with_channels(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
        shares: Vec<ChannelShare>,
    ) -> impl Future<Output = Result<ChannelSharing, AppError>> + Send;

    /// Move an app to the trash (`trashed`) or restore it from there. A
    /// trashed app is left out of every list and opens for no one; its
    /// owner's restore brings it back as it was, grants and versions included.
    fn set_trashed(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
        trashed: bool,
    ) -> impl Future<Output = Result<(), AppError>> + Send;

    /// Delete an app.
    fn delete(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
    ) -> impl Future<Output = Result<(), AppError>> + Send;

    /// The apps `user` can open on their team.
    fn list(
        &self,
        user: MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<Vec<AppSummary>, AppError>> + Send;

    /// The `limit` most recently changed apps `user` can open, each with the
    /// databases and actions its current version declares, for the AI's
    /// workspace map.
    fn outlines(
        &self,
        user: MacroUserIdStr<'static>,
        limit: usize,
    ) -> impl Future<Output = Result<Vec<AppOutline>, AppError>> + Send;

    /// The database's owner shares it with the app's team at `request`'s
    /// level, from the inbox. Checked again now: the app still exists, is
    /// shared with the team and needs that database at that level or more,
    /// and the viewer owns the database and is on the app's team. Never
    /// lowers the team's grant.
    fn approve_data_share(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        request: ApproveDataShare,
    ) -> impl Future<Output = Result<SharedDatabase, AppError>> + Send;

    /// Record that the viewer allows `version`'s manifest, which must be
    /// the current version's; answers the app as they now open it.
    fn consent(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        version: i32,
    ) -> impl Future<Output = Result<AppDetail, AppError>> + Send;

    /// Admit one bridge method served by an ordinary viewer-scoped API.
    fn authorize_bridge(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        capability: AppBridgeCapability,
    ) -> impl Future<Output = Result<(), AppError>> + Send;

    /// Admit one `showFile` read of `file`: the running version declares it
    /// and the viewer consented. The host then reads the file through the
    /// document API as the viewer, so the viewer's own access decides.
    fn authorize_file(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        file: Uuid,
    ) -> impl Future<Output = Result<(), AppError>> + Send;

    /// Read rows of a table the app declares, as the viewer, under the same
    /// per-viewer per-app limit as query runs.
    fn read_rows(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        request: ReadAppRows,
    ) -> impl Future<Output = Result<AppRows, AppError>> + Send;

    /// Add a row to a table the app declares it writes, as the viewer.
    fn add_row(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        request: AddAppRow,
    ) -> impl Future<Output = Result<AppRowWritten, AppError>> + Send;

    /// Change a row of a table the app declares it writes, as the viewer.
    fn update_row(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        request: UpdateAppRow,
    ) -> impl Future<Output = Result<AppRowWritten, AppError>> + Send;

    /// The tables `manifest` reads or writes, sampled as `user` sees them,
    /// for the tool that just saved the app. Not rate limited: it runs once
    /// per save, for at most
    /// [`MAX_SAMPLED_TABLES`](super::models::MAX_SAMPLED_TABLES) tables.
    fn sample_tables(
        &self,
        _user: &MacroUserIdStr<'static>,
        _manifest: &AppManifest,
    ) -> impl Future<Output = Result<Vec<TableSample>, AppError>> + Send {
        async { Ok(Vec::new()) }
    }

    /// What can be done with the app's current version: its declared
    /// actions, its named queries and the built-in row writes, with each
    /// input's column described as the viewer sees it.
    fn actions(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
    ) -> impl Future<Output = Result<AppActions, AppError>> + Send;

    /// Who the app runs for: the signed-in viewer, as `workspace.me()`
    /// answers. Their own identity, so it needs no consent.
    fn me(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
    ) -> impl Future<Output = Result<AppViewer, AppError>> + Send;

    /// Run one action or named query of the app's current version, as the
    /// viewer: the same server path the app's own buttons take, held to the
    /// manifest, the viewer's consent and the per-viewer per-app limit.
    ///
    /// `acting_bot` is the agent the caller authenticated as acting for the
    /// viewer (an AI host's agent, or the standard bot for an MCP client),
    /// recorded on the write; `None` takes it from the receipt, which names
    /// a bot only when a program called.
    fn run_action(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        name: &str,
        request: RunAppAction,
        acting_bot: Option<BotId>,
    ) -> impl Future<Output = Result<AppActionRun, AppError>> + Send;

    /// Run one of the app's named queries as the viewer.
    fn run_query(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        name: &str,
    ) -> impl Future<Output = Result<QueryResult, AppError>> + Send;
}
