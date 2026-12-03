//! The apps domain service.
//!
//! Access is two gates, both checked on every read and write: the
//! `entity_access` receipt for the app, and the team rule. An app belongs to
//! its creator's team and only that team's members can open it, so its
//! queries never read another team's records even for someone the app was
//! shared with directly.

#[cfg(test)]
mod test;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use chrono::Utc;
use entity_access::domain::models::{
    AccessError, AccessLevel, EditAccessLevel, EntityAccessReceipt, EntityPermission,
    OwnerAccessLevel, RequiredPermission, ViewAccessLevel,
};
use entity_access::domain::ports::{AccessibleApps, EntityAccessService};
use macro_user_id::user_id::MacroUserIdStr;
use model_entity::EntityType;
use uuid::Uuid;
use workspace_query::{QueryError, QueryResult, RecordSource, Viewer, WorkspaceQueryService};

use super::models::{
    AddAppRow, AppActionKind, AppActionRun, AppActions, AppViewer, NewAppTask, AppBridgeCapability, AppDataError, BUILTIN_ADD_ROW,
    BUILTIN_UPDATE_ROW, RunAppAction, AppRowWritten, AppRows, ApproveDataShare,
    DataNeed, UNNAMED_OWNER, data_share_request_id,
    DataShareOutcome, DataShareRequest, DataShareSkip, MAX_APP_CELLS, MAX_APP_SQL_BYTES, MAX_SAMPLED_TABLES,
    ReadAppRows, RowWrite, SharedDatabase, TableSample, UpdateAppRow,
};
use super::models::{
    App, AppDetail, AppError, AppManifest, AppOutline, AppSharing, AppSource, AppSummary,
    AppVersion, AppVersionSummary, ChannelShare, ChannelSharing, CreateApp, DeclaredDatabase,
    DeclaredFile, MAX_MANIFEST_DATABASES, MAX_MANIFEST_FILES, MAX_MANIFEST_IMAGE_HOSTS,
    MAX_MANIFEST_TABLES, MAX_NAME_CHARS, MAX_NOTE_CHARS, MAX_QUERIES, MAX_QUERY_NAME_CHARS,
    MAX_SOURCE_PART_BYTES, NamedQuery, UpdateApp,
};
use super::ports::{
    AppData, AppRepo, AppService, AppTasks, ChannelShareWrite, DataShareRequests, NoAppTasks,
    NoDataShareRequests, QueryRateLimit, StoredApp,
};

/// The apps service over its repository, access checks, the workspace
/// query layer and the data apps declare.
/// `Requests` asks a database's owner to share it when a saver cannot;
/// hosts that cannot notify anyone keep [`NoDataShareRequests`].
pub struct AppServiceImpl<
    Repo,
    Access,
    Query,
    Limit,
    Data,
    Requests = NoDataShareRequests,
    Tasks = NoAppTasks,
> {
    repo: Repo,
    access: Arc<Access>,
    query: Arc<Query>,
    limit: Limit,
    data: Data,
    requests: Requests,
    tasks: Tasks,
}

impl<Repo, Access, Query, Limit, Data> AppServiceImpl<Repo, Access, Query, Limit, Data> {
    /// The service.
    pub fn new(
        repo: Repo,
        access: Arc<Access>,
        query: Arc<Query>,
        limit: Limit,
        data: Data,
    ) -> Self {
        Self {
            repo,
            access,
            query,
            limit,
            data,
            requests: NoDataShareRequests,
            tasks: NoAppTasks,
        }
    }
}

impl<Repo, Access, Query, Limit, Data, Requests, Tasks>
    AppServiceImpl<Repo, Access, Query, Limit, Data, Requests, Tasks>
{
    /// The service, asking databases' owners through `requests`.
    pub fn with_share_requests<Next>(
        self,
        requests: Next,
    ) -> AppServiceImpl<Repo, Access, Query, Limit, Data, Next, Tasks> {
        AppServiceImpl {
            repo: self.repo,
            access: self.access,
            query: self.query,
            limit: self.limit,
            data: self.data,
            requests,
            tasks: self.tasks,
        }
    }

    /// The service, creating the tasks app actions make through `tasks`.
    pub fn with_tasks<Next>(
        self,
        tasks: Next,
    ) -> AppServiceImpl<Repo, Access, Query, Limit, Data, Requests, Next> {
        AppServiceImpl {
            repo: self.repo,
            access: self.access,
            query: self.query,
            limit: self.limit,
            data: self.data,
            requests: self.requests,
            tasks,
        }
    }
}

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> AppError {
    AppError::Internal(rootcause::Report::new(error).into_dynamic())
}

fn access_error(error: AccessError) -> AppError {
    match error {
        AccessError::Unauthorized | AccessError::UnauthorizedWithMessage(_) => AppError::Forbidden,
        AccessError::NotFound(_) => AppError::NotFound,
        other => AppError::Access(other),
    }
}

fn check_name(name: &str) -> Result<String, AppError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return Err(AppError::Invalid(format!(
            "an app name is 1 to {MAX_NAME_CHARS} characters"
        )));
    }
    Ok(name.to_owned())
}

fn check_note(note: Option<&str>, default: &str) -> Result<String, AppError> {
    let note = note.map(str::trim).filter(|note| !note.is_empty());
    let note = note.unwrap_or(default);
    if note.chars().count() > MAX_NOTE_CHARS {
        return Err(AppError::Invalid(format!(
            "a version note is at most {MAX_NOTE_CHARS} characters"
        )));
    }
    Ok(note.to_owned())
}

fn check_source(source: &AppSource) -> Result<(), AppError> {
    for (part, text) in [
        ("HTML", &source.html),
        ("CSS", &source.css),
        ("JS", &source.js),
    ] {
        if text.len() > MAX_SOURCE_PART_BYTES {
            return Err(AppError::Invalid(format!(
                "an app's {part} is at most {MAX_SOURCE_PART_BYTES} bytes"
            )));
        }
    }
    Ok(())
}

fn is_query_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name.len() <= MAX_QUERY_NAME_CHARS
}

/// Refuse a query list that cannot be stored as asked.
fn check_queries(queries: &[NamedQuery]) -> Result<(), AppError> {
    if queries.len() > MAX_QUERIES {
        return Err(AppError::Invalid(format!(
            "an app holds at most {MAX_QUERIES} queries"
        )));
    }
    let mut names = HashSet::new();
    for named in queries {
        if !is_query_name(&named.name) {
            return Err(AppError::Invalid(format!(
                "query name {:?} must start with a letter and use only letters, digits and _ \
                 (at most {MAX_QUERY_NAME_CHARS})",
                named.name
            )));
        }
        if !names.insert(named.name.as_str()) {
            return Err(AppError::Invalid(format!(
                "query {:?} appears twice",
                named.name
            )));
        }
        named
            .query
            .validate()
            .map_err(|source| AppError::InvalidQuery {
                name: named.name.clone(),
                source,
            })?;
    }
    Ok(())
}

fn data_error(error: AppDataError) -> AppError {
    match error {
        AppDataError::Refused(message) => AppError::Invalid(message),
        AppDataError::Internal(report) => AppError::Internal(report),
    }
}

/// Whether `host` is a plain public host name an app may show images from:
/// lowercase letters, digits and hyphens in at least two labels, a letter
/// top-level label, no IP address, port, path, wildcard or scheme, and not
/// one of the workspace's own domains.
pub fn image_host_allowed(host: &str) -> bool {
    const OWN_DOMAINS: [&str; 2] = ["amalgament.com", "macro.com"];
    let labels: Vec<&str> = host.split('.').collect();
    let label_ok = |label: &&str| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    };
    host.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(label_ok)
        && labels
            .last()
            .is_some_and(|top| top.len() >= 2 && top.bytes().all(|byte| byte.is_ascii_lowercase()))
        && !OWN_DOMAINS
            .iter()
            .any(|own| host == *own || host.ends_with(&format!(".{own}")))
}

/// The (database, table) pairs a save samples: each table the manifest
/// reads or writes, once, in declared order, at most
/// [`MAX_SAMPLED_TABLES`].
fn sampled_tables(manifest: &AppManifest) -> Vec<(Uuid, Uuid)> {
    let mut tables: Vec<(Uuid, Uuid)> = Vec::new();
    for declared in manifest.reads.iter().chain(&manifest.writes) {
        for table in &declared.table_ids {
            let key = (declared.database_id, *table);
            if !tables.contains(&key) {
                tables.push(key);
            }
        }
    }
    tables.truncate(MAX_SAMPLED_TABLES);
    tables
}

/// Refuse a manifest that cannot be stored as asked, before any lookup.
fn check_manifest_shape(manifest: &AppManifest) -> Result<(), AppError> {
    if manifest.files.len() > MAX_MANIFEST_FILES {
        return Err(AppError::Invalid(format!(
            "a manifest shows at most {MAX_MANIFEST_FILES} files"
        )));
    }
    if manifest.image_hosts.len() > MAX_MANIFEST_IMAGE_HOSTS {
        return Err(AppError::Invalid(format!(
            "a manifest shows images from at most {MAX_MANIFEST_IMAGE_HOSTS} sites"
        )));
    }
    if let Some(host) = manifest
        .image_hosts
        .iter()
        .find(|host| !image_host_allowed(host))
    {
        return Err(AppError::Invalid(format!(
            "image host {host:?} must be a plain lowercase host name, such as images.example.com, \
             with no scheme, port, path, wildcard or IP address, and not a workspace domain"
        )));
    }
    for (verb, list) in [("reads", &manifest.reads), ("writes", &manifest.writes)] {
        if list.len() > MAX_MANIFEST_DATABASES {
            return Err(AppError::Invalid(format!(
                "a manifest {verb} at most {MAX_MANIFEST_DATABASES} databases"
            )));
        }
        let mut seen = HashSet::new();
        for declared in list {
            if !seen.insert(declared.database_id) {
                return Err(AppError::Invalid(format!(
                    "the manifest {verb} database {} twice",
                    declared.database_id
                )));
            }
            if declared.table_ids.is_empty() || declared.table_ids.len() > MAX_MANIFEST_TABLES {
                return Err(AppError::Invalid(format!(
                    "database {} in the manifest's {verb} names 1 to {MAX_MANIFEST_TABLES} tables",
                    declared.database_id
                )));
            }
        }
    }
    Ok(())
}

/// Refuse named queries that read what the manifest does not declare.
fn check_queries_declared(queries: &[NamedQuery], manifest: &AppManifest) -> Result<(), AppError> {
    for named in queries {
        let declared = query_declared(&named.query.source, manifest);
        if !declared {
            return Err(AppError::Invalid(format!(
                "query {:?} reads {} the manifest does not declare",
                named.name,
                source_words(&named.query.source)
            )));
        }
    }
    Ok(())
}

fn query_declared(source: &RecordSource, manifest: &AppManifest) -> bool {
    match source {
        RecordSource::Tasks => manifest.tasks,
        RecordSource::Documents => manifest.documents,
        RecordSource::Projects => manifest.projects,
        RecordSource::DatabaseRows { table_id } => manifest.reads_any_table(*table_id),
    }
}

fn source_words(source: &RecordSource) -> String {
    match source {
        RecordSource::Tasks => "tasks".to_owned(),
        RecordSource::Documents => "documents".to_owned(),
        RecordSource::Projects => "projects".to_owned(),
        RecordSource::DatabaseRows { table_id } => format!("table {table_id}"),
    }
}

/// The app id and the authenticated user a receipt names.
/// The agent a receipt names as acting for its user: set when a program,
/// not the person's own page, made the call.
fn receipt_bot<P: RequiredPermission>(receipt: &EntityAccessReceipt<P>) -> Option<bot_id::BotId> {
    match receipt.auth() {
        entity_access::domain::models::EntityAccessAuth::Bot(bot) => Some(bot.bot_id()),
        _ => None,
    }
}

fn receipt_parts<P: RequiredPermission>(
    receipt: &EntityAccessReceipt<P>,
) -> Result<(Uuid, MacroUserIdStr<'static>, AccessLevel), AppError> {
    let id = receipt
        .entity()
        .entity_id
        .parse::<Uuid>()
        .map_err(|_| AppError::NotFound)?;
    // Apps run as a person: bots and internal callers have no viewer.
    let user = receipt
        .acting_user_id()
        .cloned()
        .ok_or(AppError::Forbidden)?;
    let level = match receipt.entity_permission() {
        EntityPermission::AccessLevel { access_level } => *access_level,
        _ => return Err(AppError::Forbidden),
    };
    Ok((id, user, level))
}

fn detail(
    stored: StoredApp,
    version: AppVersion,
    access: AccessLevel,
    consented: bool,
) -> AppDetail {
    let StoredApp { app, sharing } = stored;
    AppDetail {
        id: app.id,
        name: app.name,
        owner_id: app.user_id.as_ref().to_owned(),
        team_id: app.team_id,
        sharing,
        access,
        version: version.version,
        source: version.source,
        queries: version.queries,
        manifest: version.manifest,
        author_id: version.created_by,
        consented,
        note: version.note,
        created_at: app.created_at,
        updated_at: app.updated_at,
        shared_data: Vec::new(),
        shared_channels: 0,
    }
}

impl<Repo, Access, Query, Limit, Data, Requests, Tasks>
    AppServiceImpl<Repo, Access, Query, Limit, Data, Requests, Tasks>
where
    Repo: AppRepo,
    Access: EntityAccessService + AccessibleApps,
    Query: WorkspaceQueryService,
    Limit: QueryRateLimit,
    Data: AppData,
    Requests: DataShareRequests,
    Tasks: AppTasks,
{
    /// Check a manifest against what `saver` can open, and fill in the
    /// names its consent card shows. Every declared database must exist and
    /// be open to the saver, and every declared table must be one of its.
    /// `stored` says the manifest is a saved version's, whose names the
    /// server filled in, so a refusal may name the database.
    async fn checked_manifest(
        &self,
        saver: &MacroUserIdStr<'static>,
        manifest: AppManifest,
        queries: &[NamedQuery],
        stored: bool,
    ) -> Result<AppManifest, AppError> {
        check_manifest_shape(&manifest)?;
        check_queries_declared(queries, &manifest)?;
        super::actions::check_actions(&manifest, queries)?;
        super::pages::check_pages(&manifest.pages)?;
        let manifest = self.checked_files(saver, manifest).await?;
        if manifest.reads.is_empty() && manifest.writes.is_empty() {
            return Ok(manifest);
        }
        let openable: HashMap<Uuid, _> = self
            .data
            .openable_databases(saver)
            .await
            .map_err(AppError::Internal)?
            .into_iter()
            .map(|database| (database.id, database))
            .collect();
        let fill = |list: Vec<DeclaredDatabase>| {
            list.into_iter()
                .map(|declared| {
                    let database = openable.get(&declared.database_id).ok_or_else(|| {
                        if stored {
                            AppError::DataUnavailable {
                                database_id: declared.database_id,
                                name: declared.name.clone(),
                            }
                        } else {
                            AppError::Invalid(format!(
                                "database {} does not exist or you cannot open it",
                                declared.database_id
                            ))
                        }
                    })?;
                    if let Some(table) = declared
                        .table_ids
                        .iter()
                        .find(|table| !database.table_ids.contains(table))
                    {
                        return Err(AppError::Invalid(format!(
                            "table {table} is not a table of database {}",
                            declared.database_id
                        )));
                    }
                    Ok(DeclaredDatabase {
                        name: database.name.clone(),
                        ..declared
                    })
                })
                .collect::<Result<Vec<_>, AppError>>()
        };
        let manifest = AppManifest {
            reads: fill(manifest.reads)?,
            writes: fill(manifest.writes)?,
            ..manifest
        };
        self.check_writes(saver, &manifest).await?;
        Ok(manifest)
    }

    /// Give the app's team the access to each database `manifest` declares
    /// that the app needs: view for one it only reads, edit for one it
    /// writes. Only what the manifest declares, never more; a team that
    /// already holds that level or more is left as it is. A database the
    /// saver can share is shared with their own rights. For one they
    /// cannot, its owner, when on the app's team, is asked in their inbox
    /// and it is reported as waiting for them; it is never shared by anyone
    /// else. Each (app, database, level) is asked about once, however often
    /// it is saved. Never fails: each database's outcome is reported.
    async fn share_data(
        &self,
        app: &App,
        manifest: &AppManifest,
        saver: &MacroUserIdStr<'static>,
    ) -> Vec<SharedDatabase> {
        let Some(team_id) = app.team_id else {
            return Vec::new();
        };
        let mut shared = Vec::new();
        for need in manifest.data_needs() {
            let outcome = self.share_one(app, team_id, &need, saver).await;
            shared.push(SharedDatabase {
                database_id: need.database_id,
                name: need.name,
                level: need.level,
                outcome,
            });
        }
        shared
    }

    #[tracing::instrument(name = "apps.share_data", skip_all, fields(app_id = %app.id, database_id = %need.database_id, level = ?need.level, outcome = tracing::field::Empty))]
    async fn share_one(
        &self,
        app: &App,
        team_id: Uuid,
        need: &DataNeed,
        saver: &MacroUserIdStr<'static>,
    ) -> DataShareOutcome {
        let outcome = match self
            .repo
            .database_team_level(need.database_id, team_id)
            .await
        {
            Ok(current) if need.level.covered_by(current) => DataShareOutcome::AlreadyShared,
            Ok(_) => match self
                .data
                .share_database_with_team(saver, need.database_id, need.level)
                .await
            {
                Ok(()) => DataShareOutcome::Shared,
                Err(DataShareSkip::NotOwner) => self.ask_owner(app, team_id, need, saver).await,
                Err(reason) => DataShareOutcome::Skipped { reason },
            },
            Err(error) => {
                tracing::warn!(error = ?error, "the team's database grant could not be read");
                DataShareOutcome::Skipped {
                    reason: DataShareSkip::Failed,
                }
            }
        };
        tracing::Span::current().record("outcome", tracing::field::debug(&outcome));
        outcome
    }

    /// The database's owner when they are on team `team_id`, with the name
    /// a viewer sees: their display name, else [`UNNAMED_OWNER`], never their
    /// email. `None` when it is gone or its owner is not on the team.
    async fn team_owner(
        &self,
        database: Uuid,
        team_id: Uuid,
    ) -> Option<(MacroUserIdStr<'static>, String)> {
        let owner = self
            .repo
            .database_owner(database, team_id)
            .await
            .inspect_err(|error| tracing::warn!(error = ?error, "a database owner could not be read"))
            .ok()
            .flatten()
            .filter(|owner| owner.on_team)?;
        let user = MacroUserIdStr::try_from(owner.user_id).ok()?;
        let name = owner.name.unwrap_or_else(|| UNNAMED_OWNER.to_owned());
        Some((user, name))
    }

    /// Ask the owner of a database the saver cannot share to share it. An
    /// owner off the app's team is never asked: Approve shares with the
    /// owner's own team, which would not be this one.
    async fn ask_owner(
        &self,
        app: &App,
        team_id: Uuid,
        need: &DataNeed,
        saver: &MacroUserIdStr<'static>,
    ) -> DataShareOutcome {
        let not_owner = DataShareOutcome::Skipped {
            reason: DataShareSkip::NotOwner,
        };
        let Some((owner, owner_name)) = self.team_owner(need.database_id, team_id).await else {
            return not_owner;
        };
        let asked = self
            .requests
            .ask_owner(DataShareRequest {
                request_id: data_share_request_id(app.id, need.database_id, need.level),
                owner,
                saver: saver.clone(),
                app_id: app.id,
                app_name: app.name.clone(),
                team_id,
                database_id: need.database_id,
                database_name: need.name.clone(),
                level: need.level,
            })
            .await
            .inspect_err(|error| {
                tracing::warn!(error = ?error, "a database owner could not be asked to share it");
            });
        if !matches!(asked, Ok(true)) {
            return not_owner;
        }
        DataShareOutcome::PendingOwner { owner_name }
    }

    /// For a shared app as `viewer` opens it: each database it declares that
    /// the team cannot use yet, waiting for its owner, or that only an owner
    /// off the team could share. An open whose data the team already has
    /// only reads one grant per database. For a database the team lacks:
    ///
    /// - Opened by the app's owner who also owns the database: shared as a
    ///   save would share it (`share_one`). They shared the app, which
    ///   shares its data, and the data is theirs. This heals an app shared
    ///   before its data was.
    /// - Opened by the app's owner only: its owner is asked, once.
    /// - Opened by the database's owner who does not own the app: never
    ///   shared, since opening someone else's app is not consent. Their
    ///   inbox gets the request (once) to Approve, and they are never told
    ///   to wait for themselves.
    /// - Anyone else: reported as waiting, read only.
    async fn open_shared_data(
        &self,
        app: &App,
        manifest: &AppManifest,
        viewer: &MacroUserIdStr<'static>,
    ) -> Vec<SharedDatabase> {
        let Some(team_id) = app.team_id else {
            return Vec::new();
        };
        let opened_by_app_owner = app.user_id.as_ref() == viewer.as_ref();
        let mut waiting = Vec::new();
        for need in manifest.data_needs() {
            let current = match self.repo.database_team_level(need.database_id, team_id).await {
                Ok(current) => current,
                Err(error) => {
                    tracing::warn!(error = ?error, "the team's database grant could not be read");
                    continue;
                }
            };
            if need.level.covered_by(current) {
                continue;
            }

            let owner = self.team_owner(need.database_id, team_id).await;
            let opened_by_data_owner = owner
                .as_ref()
                .is_some_and(|(owner, _)| owner.as_ref() == viewer.as_ref());
            let outcome = match (opened_by_app_owner, opened_by_data_owner) {
                (true, true) => self.share_one(app, team_id, &need, viewer).await,
                (true, false) => self.ask_owner(app, team_id, &need, viewer).await,
                (false, true) => {
                    // The request is the app owner's, as if they had saved it.
                    self.ask_owner(app, team_id, &need, &app.user_id).await;
                    continue;
                }
                (false, false) => match owner {
                    Some((_, owner_name)) => DataShareOutcome::PendingOwner { owner_name },
                    None => DataShareOutcome::Skipped {
                        reason: DataShareSkip::NotOwner,
                    },
                },
            };
            if matches!(outcome, DataShareOutcome::Shared | DataShareOutcome::AlreadyShared) {
                continue;
            }
            waiting.push(SharedDatabase {
                database_id: need.database_id,
                name: need.name,
                level: need.level,
                outcome,
            });
        }
        waiting
    }

    /// Refuse a manifest that writes a database its saver can only view:
    /// declaring a write asks the team (and the database's owner) for edit,
    /// so only someone who can edit it may declare it.
    async fn check_writes(
        &self,
        saver: &MacroUserIdStr<'static>,
        manifest: &AppManifest,
    ) -> Result<(), AppError> {
        for declared in &manifest.writes {
            if !self
                .data
                .can_edit_database(saver, declared.database_id)
                .await
                .map_err(data_error)?
            {
                let name = if declared.name.is_empty() {
                    format!("database {}", declared.database_id)
                } else {
                    declared.name.clone()
                };
                return Err(AppError::Invalid(format!(
                    "You can only view {name}, so an app you save cannot change it."
                )));
            }
        }
        Ok(())
    }

    /// Every declared file must be one the saver can view; names are
    /// cleared, so a consent card never shows a name the app chose. Whether
    /// a file is an image is checked when it is read: the host hands the app
    /// only `image/*` content.
    async fn checked_files(
        &self,
        saver: &MacroUserIdStr<'static>,
        manifest: AppManifest,
    ) -> Result<AppManifest, AppError> {
        let mut files = Vec::with_capacity(manifest.files.len());
        for declared in manifest.files {
            match self
                .access
                .generate_entity_access_receipt::<ViewAccessLevel>(
                    &saver.0,
                    None,
                    &declared.file_id.to_string(),
                    EntityType::Document,
                )
                .await
            {
                Ok(_) => files.push(DeclaredFile {
                    file_id: declared.file_id,
                    name: String::new(),
                }),
                Err(
                    AccessError::Unauthorized
                    | AccessError::UnauthorizedWithMessage(_)
                    | AccessError::NotFound(_),
                ) => {
                    return Err(AppError::Invalid(format!(
                        "file {} does not exist or you cannot view it",
                        declared.file_id
                    )));
                }
                Err(other) => return Err(AppError::Access(other)),
            }
        }
        Ok(AppManifest { files, ..manifest })
    }

    /// Whether `user` may run `version` now: they wrote it, or they allowed
    /// exactly its manifest's rights.
    async fn consented(
        &self,
        id: Uuid,
        version: &AppVersion,
        user: &MacroUserIdStr<'_>,
    ) -> Result<bool, AppError> {
        if version.created_by == user.as_ref() {
            return Ok(true);
        }
        Ok(self
            .repo
            .get_consent(id, user)
            .await
            .map_err(internal)?
            .is_some_and(|allowed| allowed == version.manifest.rights()))
    }

    /// For a running app's call: the app, its viewer and its current
    /// version, once the call fits the viewer's per-app limit and the viewer
    /// may run that version.
    async fn admitted(
        &self,
        receipt: &EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<(StoredApp, Viewer, AppVersion), AppError> {
        let (stored, viewer, _) = self.load(receipt).await?;
        if !self
            .limit
            .admit(&viewer.user_id, stored.app.id)
            .await
            .map_err(AppError::Internal)?
        {
            return Err(AppError::RateLimited);
        }
        let version = self
            .runnable(stored.app.id, stored.app.current_version, &viewer)
            .await?;
        Ok((stored, viewer, version))
    }

    /// Write one row the manifest declares, as the viewer.
    async fn write(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        database: Uuid,
        write: RowWrite,
    ) -> Result<AppRowWritten, AppError> {
        let (table, cells) = match &write {
            RowWrite::Add { table_id, cells }
            | RowWrite::Update {
                table_id, cells, ..
            } => (*table_id, cells.len()),
        };
        if cells == 0 || cells > MAX_APP_CELLS {
            return Err(AppError::Invalid(format!(
                "a row write holds 1 to {MAX_APP_CELLS} cells"
            )));
        }
        let bot = receipt_bot(&receipt);
        let (_, viewer, version) = self.admitted(&receipt).await?;
        if !version.manifest.writes_table(database, table) {
            return Err(AppError::Undeclared(
                "this app did not declare that it changes this table".to_owned(),
            ));
        }
        let row_id = self
            .data
            .write_row(&viewer.user_id, bot, database, write)
            .await
            .map_err(data_error)?;
        Ok(AppRowWritten { row_id })
    }

    /// One table an action writes, with its columns as `user` sees them.
    async fn action_table(
        &self,
        user: &MacroUserIdStr<'static>,
        database: Uuid,
        table: Uuid,
        labeled: bool,
    ) -> Result<TableSample, AppError> {
        let sample = self
            .data
            .sample_tables(user, &[(database, table)], labeled)
            .await
            .map_err(data_error)?
            .into_iter()
            .next()
            .ok_or_else(|| {
                AppError::Undeclared("this table is not available here".to_owned())
            })?;
        if sample.columns.is_empty() {
            return Err(AppError::Undeclared(
                sample
                    .error
                    .unwrap_or_else(|| "This table is not available to you.".to_owned()),
            ));
        }
        Ok(sample)
    }

    /// Write one row a running version's action or built-in names, as the
    /// viewer, once the manifest declares its table.
    async fn action_write(
        &self,
        viewer: &Viewer,
        bot: Option<bot_id::BotId>,
        manifest: &AppManifest,
        database: Uuid,
        write: RowWrite,
    ) -> Result<Option<Uuid>, AppError> {
        let (table, cells) = match &write {
            RowWrite::Add { table_id, cells }
            | RowWrite::Update {
                table_id, cells, ..
            } => (*table_id, cells.len()),
        };
        if cells == 0 || cells > MAX_APP_CELLS {
            return Err(AppError::Invalid(format!(
                "a row write holds 1 to {MAX_APP_CELLS} cells"
            )));
        }
        if !manifest.writes_table(database, table) {
            return Err(AppError::Undeclared(
                "this app did not declare that it changes this table".to_owned(),
            ));
        }
        self.data
            .write_row(&viewer.user_id, bot, database, write)
            .await
            .map_err(data_error)
    }

    /// The current version, once `viewer` may run it.
    async fn runnable(
        &self,
        id: Uuid,
        current: i32,
        viewer: &Viewer,
    ) -> Result<AppVersion, AppError> {
        let version = self.version_of(id, current).await?;
        if !self.consented(id, &version, &viewer.user_id).await? {
            return Err(AppError::Undeclared(
                "allow this app before it reads or changes anything".to_owned(),
            ));
        }
        Ok(version)
    }

    /// The apps `user` can open on their team with their access to each,
    /// most recently changed first: the catalog `GET /apps` lists.
    async fn openable(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> Result<Vec<(App, AccessLevel)>, AppError> {
        let grants: BTreeMap<Uuid, AccessLevel> = self
            .access
            .accessible_apps(user)
            .await
            .map_err(access_error)?
            .into_iter()
            .collect();
        let ids: Vec<Uuid> = grants.keys().copied().collect();
        let viewer_team = self.team_of(user).await?;
        let mut apps: Vec<(App, AccessLevel)> = self
            .repo
            .list(&ids)
            .await
            .map_err(internal)?
            .into_iter()
            .filter(|app| Self::on_team(app, user, viewer_team))
            .filter_map(|app| grants.get(&app.id).map(|access| (app, *access)))
            .collect();
        apps.sort_by(|(a, _), (b, _)| b.updated_at.cmp(&a.updated_at));
        Ok(apps)
    }

    async fn team_of(&self, user: &MacroUserIdStr<'_>) -> Result<Option<Uuid>, AppError> {
        Ok(self
            .access
            .get_user_team(user)
            .await
            .map_err(access_error)?
            .map(|team| team.team_id))
    }

    /// The team rule: a team app opens only for that team's members, a
    /// teamless one only for its owner.
    fn on_team(app: &App, user: &MacroUserIdStr<'_>, viewer_team: Option<Uuid>) -> bool {
        match app.team_id {
            Some(team) => viewer_team == Some(team),
            None => app.user_id.as_ref() == user.as_ref(),
        }
    }

    /// Load the receipt's app and apply the team rule.
    async fn load<P: RequiredPermission>(
        &self,
        receipt: &EntityAccessReceipt<P>,
    ) -> Result<(StoredApp, Viewer, AccessLevel), AppError> {
        let (id, user, level) = receipt_parts(receipt)?;
        let stored = self
            .repo
            .get(id)
            .await
            .map_err(internal)?
            .ok_or(AppError::NotFound)?;
        let viewer_team = self.team_of(&user).await?;
        if !Self::on_team(&stored.app, &user, viewer_team) {
            return Err(AppError::OtherTeam);
        }
        Ok((
            stored,
            Viewer {
                user_id: user,
                team_id: viewer_team,
            },
            level,
        ))
    }

    async fn version_of(&self, id: Uuid, version: i32) -> Result<AppVersion, AppError> {
        self.repo
            .get_version(id, version)
            .await
            .map_err(internal)?
            .ok_or(AppError::VersionNotFound(version))
    }

    /// The app as it stands now, for `viewer` at `access`.
    async fn current(
        &self,
        id: Uuid,
        access: AccessLevel,
        viewer: &MacroUserIdStr<'_>,
    ) -> Result<AppDetail, AppError> {
        let stored = self
            .repo
            .get(id)
            .await
            .map_err(internal)?
            .ok_or(AppError::NotFound)?;
        let version = self.version_of(id, stored.app.current_version).await?;
        let consented = self.consented(id, &version, viewer).await?;
        Ok(detail(stored, version, access, consented))
    }

    /// Record that the author of version `replaced` allowed its manifest.
    /// Writing a version consents to it only while it is current; once
    /// someone else's version replaces it, this keeps the author's consent,
    /// so a later version with the same manifest runs for them without
    /// asking again, and one with a new manifest still asks.
    async fn keep_author_consent(&self, id: Uuid, replaced: i32) -> Result<(), AppError> {
        let version = self.version_of(id, replaced).await?;
        let Ok(author) = MacroUserIdStr::try_from(version.created_by) else {
            return Ok(());
        };
        self.repo
            .set_consent(id, &author, &version.manifest.rights())
            .await
            .map_err(internal)
    }

    /// Save `source`, `queries` and a checked `manifest` as the version
    /// after `current`, saved by `user`.
    #[expect(clippy::too_many_arguments, reason = "one version's parts")]
    async fn save_version(
        &self,
        id: Uuid,
        current: i32,
        source: AppSource,
        queries: Vec<NamedQuery>,
        manifest: AppManifest,
        note: String,
        user: &MacroUserIdStr<'_>,
    ) -> Result<(), AppError> {
        self.keep_author_consent(id, current).await?;
        let version = AppVersion {
            version: current + 1,
            source,
            queries,
            manifest,
            note,
            created_by: user.as_ref().to_owned(),
            created_at: Utc::now(),
        };
        if !self
            .repo
            .add_version(id, &version)
            .await
            .map_err(internal)?
        {
            // Another edit landed first; the caller retries from it.
            let now = self
                .repo
                .get(id)
                .await
                .map_err(internal)?
                .ok_or(AppError::NotFound)?;
            return Err(AppError::Stale {
                base: current,
                current: now.app.current_version,
            });
        }
        Ok(())
    }
}

impl<Repo, Access, Query, Limit, Data, Requests, Tasks> AppService
    for AppServiceImpl<Repo, Access, Query, Limit, Data, Requests, Tasks>
where
    Repo: AppRepo,
    Access: EntityAccessService + AccessibleApps,
    Query: WorkspaceQueryService,
    Limit: QueryRateLimit,
    Data: AppData,
    Requests: DataShareRequests,
    Tasks: AppTasks,
{
    #[tracing::instrument(name = "apps.create", skip_all, fields(app_id), err)]
    async fn create(
        &self,
        creator: MacroUserIdStr<'static>,
        request: CreateApp,
    ) -> Result<AppDetail, AppError> {
        let name = check_name(&request.name)?;
        check_source(&request.source)?;
        check_queries(&request.queries)?;
        let manifest = self
            .checked_manifest(&creator, request.manifest, &request.queries, false)
            .await?;
        let note = check_note(request.note.as_deref(), "Created")?;
        let team_id = self.team_of(&creator).await?;
        let sharing = request.sharing.unwrap_or(AppSharing::Private);
        if sharing.is_shared() && team_id.is_none() {
            return Err(AppError::NoTeam);
        }
        let now = Utc::now();
        let app = App {
            id: Uuid::now_v7(),
            name,
            user_id: creator.clone(),
            team_id,
            current_version: 1,
            created_at: now,
            updated_at: now,
        };
        tracing::Span::current().record("app_id", tracing::field::display(app.id));
        let first = AppVersion {
            version: 1,
            source: request.source,
            queries: request.queries,
            manifest,
            note,
            created_by: creator.as_ref().to_owned(),
            created_at: now,
        };
        self.repo
            .create(&app, &first, sharing)
            .await
            .map_err(internal)?;
        let shared_data = if sharing.is_shared() {
            self.share_data(&app, &first.manifest, &creator).await
        } else {
            Vec::new()
        };
        Ok(AppDetail {
            shared_data,
            ..detail(StoredApp { app, sharing }, first, AccessLevel::Owner, true)
        })
    }

    #[tracing::instrument(name = "apps.get", skip_all, fields(app_id = %receipt.entity().entity_id), err)]
    async fn get(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<AppDetail, AppError> {
        let (stored, viewer, access) = self.load(&receipt).await?;
        let version = self
            .version_of(stored.app.id, stored.app.current_version)
            .await?;
        let consented = self
            .consented(stored.app.id, &version, &viewer.user_id)
            .await?;
        // A shared app says which of its data the team still waits on, and
        // shares what its opener may share.
        let shared_data = if stored.sharing.is_shared() {
            self.open_shared_data(&stored.app, &version.manifest, &viewer.user_id).await
        } else {
            Vec::new()
        };
        // Only the owner manages sharing, so only the owner is told who
        // else the app reaches.
        let shared_channels = if access == AccessLevel::Owner {
            self.repo
                .channel_share_count(stored.app.id)
                .await
                .map_err(internal)?
        } else {
            0
        };
        Ok(AppDetail {
            shared_data,
            shared_channels,
            ..detail(stored, version, access, consented)
        })
    }

    #[tracing::instrument(name = "apps.update", skip_all, fields(app_id = %receipt.entity().entity_id), err)]
    async fn update(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        request: UpdateApp,
    ) -> Result<AppDetail, AppError> {
        let (stored, viewer, access) = self.load(&receipt).await?;
        let id = stored.app.id;
        let current = stored.app.current_version;
        if let Some(base) = request.base_version
            && base != current
        {
            return Err(AppError::Stale { base, current });
        }
        let name = request.name.as_deref().map(check_name).transpose()?;
        if let Some(source) = &request.source {
            check_source(source)?;
        }
        if let Some(queries) = &request.queries {
            check_queries(queries)?;
        }
        let note = check_note(request.note.as_deref(), "Edited")?;
        let mut shared = stored.sharing.is_shared();
        // The owner sharing the app (again, which retries what was skipped
        // and asks every owner again) shares the data it needs too.
        let mut explicit_share = false;
        if let Some(sharing) = request.sharing
            && access == AccessLevel::Owner
        {
            shared = sharing.is_shared();
            explicit_share = shared;
        }
        let mut saved_version = false;
        if let Some(sharing) = request.sharing
            && sharing != stored.sharing
        {
            // Sharing is the owner's decision alone.
            if access != AccessLevel::Owner {
                return Err(AppError::Forbidden);
            }
            let team_id = stored.app.team_id.ok_or(AppError::NoTeam)?;
            self.repo
                .set_sharing(id, team_id, sharing)
                .await
                .map_err(internal)?;
        }
        if request.source.is_some() || request.queries.is_some() || request.manifest.is_some() {
            let previous = self.version_of(id, current).await?;
            let queries = request.queries.unwrap_or(previous.queries);
            // The saver vouches for what the new version reaches, so it is
            // checked against what they can open, even when kept as it was.
            let stored_manifest = request.manifest.is_none();
            // A version anyone saves while the app is shared may reach new
            // data; the team gets what it needs, as far as the saver may
            // share it, and the owners of the rest are asked.
            saved_version = true;
            let manifest = self
                .checked_manifest(
                    &viewer.user_id,
                    request.manifest.unwrap_or(previous.manifest),
                    &queries,
                    stored_manifest,
                )
                .await?;
            self.save_version(
                id,
                current,
                request.source.unwrap_or(previous.source),
                queries,
                manifest,
                note,
                &viewer.user_id,
            )
            .await?;
        }
        if let Some(name) = name
            && !self.repo.rename(id, &name).await.map_err(internal)?
        {
            return Err(AppError::NotFound);
        }
        let mut detail = self.current(id, access, &viewer.user_id).await?;
        if shared && (explicit_share || saved_version) {
            detail.shared_data = self
                .share_data(&stored.app, &detail.manifest, &viewer.user_id)
                .await;
        }
        Ok(detail)
    }

    #[tracing::instrument(name = "apps.versions", skip_all, fields(app_id = %receipt.entity().entity_id), err)]
    async fn versions(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<Vec<AppVersionSummary>, AppError> {
        let (stored, _, _) = self.load(&receipt).await?;
        let current = stored.app.current_version;
        Ok(self
            .repo
            .list_versions(stored.app.id)
            .await
            .map_err(internal)?
            .into_iter()
            .map(|version| AppVersionSummary {
                current: version.version == current,
                version: version.version,
                note: version.note,
                created_by: version.created_by,
                created_at: version.created_at,
            })
            .collect())
    }

    #[tracing::instrument(name = "apps.restore", skip_all, fields(app_id = %receipt.entity().entity_id), err)]
    async fn restore(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        version: i32,
        base_version: Option<i32>,
    ) -> Result<AppDetail, AppError> {
        let (stored, viewer, access) = self.load(&receipt).await?;
        let id = stored.app.id;
        let current = stored.app.current_version;
        // The caller's base must still be current; `save_version` then lands
        // only while it still is, so nothing newer is restored over.
        if let Some(base) = base_version
            && base != current
        {
            return Err(AppError::Stale { base, current });
        }
        let earlier = self.version_of(id, version).await?;
        // Restoring the version already shown changes nothing, so a repeated
        // restore never stacks copies.
        if version != current {
            let manifest = self
                .checked_manifest(&viewer.user_id, earlier.manifest, &earlier.queries, true)
                .await?;
            self.save_version(
                id,
                current,
                earlier.source,
                earlier.queries,
                manifest,
                format!("Restored version {version}"),
                &viewer.user_id,
            )
            .await?;
        }
        let mut detail = self.current(id, access, &viewer.user_id).await?;
        if version != current && stored.sharing.is_shared() {
            detail.shared_data = self
                .share_data(&stored.app, &detail.manifest, &viewer.user_id)
                .await;
        }
        Ok(detail)
    }

    #[tracing::instrument(name = "apps.share_with_channels", skip_all, fields(app_id = %receipt.entity().entity_id, channels = shares.len()), err)]
    async fn share_with_channels(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
        shares: Vec<ChannelShare>,
    ) -> Result<ChannelSharing, AppError> {
        let (stored, viewer, _) = self.load(&receipt).await?;
        // The check and every write happen in the repository's one
        // transaction under the app's row lock, so neither a membership
        // change nor an edit of the manifest can slip in between.
        match self
            .repo
            .share_with_channels(stored.app.id, &viewer.user_id, &shares)
            .await
            .map_err(internal)?
        {
            ChannelShareWrite::Shared(shared_data) => Ok(ChannelSharing { shared_data }),
            ChannelShareWrite::Gone => Err(AppError::NotFound),
            ChannelShareWrite::NoTeam => Err(AppError::Invalid(
                "an app with no team is its owner's alone and cannot be shared".to_owned(),
            )),
            ChannelShareWrite::ChannelRefused(channel) => Err(AppError::Invalid(format!(
                "channel {channel} is not one you are in whose members are all on this app's \
                 team; share with a teammate through your direct message with them"
            ))),
        }
    }

    #[tracing::instrument(name = "apps.set_trashed", skip_all, fields(app_id = %receipt.entity().entity_id, trashed = trashed), err)]
    async fn set_trashed(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
        trashed: bool,
    ) -> Result<(), AppError> {
        let (id, _, _) = receipt_parts(&receipt)?;
        // The owner receipt is the check: a trashed app does not load, so
        // restoring one cannot go through `load`.
        if !self.repo.set_trashed(id, trashed).await.map_err(internal)? {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    #[tracing::instrument(name = "apps.delete", skip_all, fields(app_id = %receipt.entity().entity_id), err)]
    async fn delete(&self, receipt: EntityAccessReceipt<OwnerAccessLevel>) -> Result<(), AppError> {
        let (stored, _, _) = self.load(&receipt).await?;
        if !self.repo.delete(stored.app.id).await.map_err(internal)? {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    #[tracing::instrument(name = "apps.list", skip_all, err)]
    async fn list(&self, user: MacroUserIdStr<'static>) -> Result<Vec<AppSummary>, AppError> {
        Ok(self
            .openable(&user)
            .await?
            .into_iter()
            .map(|(app, access)| AppSummary {
                id: app.id,
                name: app.name,
                owner_id: app.user_id.as_ref().to_owned(),
                access,
                created_at: app.created_at,
                updated_at: app.updated_at,
            })
            .collect())
    }

    #[tracing::instrument(name = "apps.outlines", skip_all, fields(limit = limit, outlined = tracing::field::Empty), err)]
    async fn outlines(
        &self,
        user: MacroUserIdStr<'static>,
        limit: usize,
    ) -> Result<Vec<AppOutline>, AppError> {
        let mut outlines = Vec::new();
        // One version read per app shown; the map shows only a few.
        for (app, _) in self.openable(&user).await?.into_iter().take(limit) {
            let Some(version) = self
                .repo
                .get_version(app.id, app.current_version)
                .await
                .map_err(internal)?
            else {
                continue;
            };
            outlines.push(AppOutline::of(app.id, app.name, &version));
        }
        tracing::Span::current().record("outlined", outlines.len());
        Ok(outlines)
    }

    #[tracing::instrument(name = "apps.approve_data_share", skip_all, fields(app_id = %receipt.entity().entity_id, database_id = %request.database_id, level = ?request.level), err)]
    async fn approve_data_share(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        request: ApproveDataShare,
    ) -> Result<SharedDatabase, AppError> {
        let (stored, viewer, _) = self.load(&receipt).await?;
        let team_id = match (stored.sharing.is_shared(), stored.app.team_id) {
            (true, Some(team_id)) => team_id,
            _ => {
                return Err(AppError::Invalid(
                    "this app is no longer shared with the team".to_owned(),
                ));
            }
        };
        let version = self
            .version_of(stored.app.id, stored.app.current_version)
            .await?;
        let need = version
            .manifest
            .data_needs()
            .into_iter()
            .find(|need| need.database_id == request.database_id && need.level >= request.level)
            .ok_or_else(|| {
                AppError::Invalid(
                    "this app no longer needs that database at that level".to_owned(),
                )
            })?;
        let owner = self
            .repo
            .database_owner(request.database_id, team_id)
            .await
            .map_err(internal)?
            .ok_or(AppError::NotFound)?;
        if owner.user_id != viewer.user_id.as_ref() || !owner.on_team {
            return Err(AppError::Forbidden);
        }
        let current = self
            .repo
            .database_team_level(request.database_id, team_id)
            .await
            .map_err(internal)?;
        let outcome = if request.level.covered_by(current) {
            DataShareOutcome::AlreadyShared
        } else {
            match self
                .data
                .share_database_with_team(&viewer.user_id, request.database_id, request.level)
                .await
            {
                Ok(()) => DataShareOutcome::Shared,
                Err(DataShareSkip::NotOwner) => return Err(AppError::Forbidden),
                Err(reason) => DataShareOutcome::Skipped { reason },
            }
        };
        Ok(SharedDatabase {
            database_id: request.database_id,
            name: need.name,
            level: request.level,
            outcome,
        })
    }

    #[tracing::instrument(name = "apps.consent", skip_all, fields(app_id = %receipt.entity().entity_id), err)]
    async fn consent(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        version: i32,
    ) -> Result<AppDetail, AppError> {
        let (stored, viewer, access) = self.load(&receipt).await?;
        let current = stored.app.current_version;
        if version != current {
            return Err(AppError::Stale {
                base: version,
                current,
            });
        }
        let shown = self.version_of(stored.app.id, current).await?;
        self.repo
            .set_consent(stored.app.id, &viewer.user_id, &shown.manifest.rights())
            .await
            .map_err(internal)?;
        Ok(detail(stored, shown, access, true))
    }

    #[tracing::instrument(name = "apps.authorize_bridge", skip_all, fields(app_id = %receipt.entity().entity_id), err)]
    async fn authorize_bridge(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        capability: AppBridgeCapability,
    ) -> Result<(), AppError> {
        let (_, _, version) = self.admitted(&receipt).await?;
        let declared = match capability {
            AppBridgeCapability::ListTasks => version.manifest.tasks,
            AppBridgeCapability::CreateTask => version.manifest.create_tasks,
            AppBridgeCapability::ListContacts => version.manifest.contacts,
            AppBridgeCapability::ListCompanies => version.manifest.companies,
            AppBridgeCapability::CreateDocument => version.manifest.create_documents,
        };
        if !declared {
            return Err(AppError::Undeclared(
                "this app did not declare this workspace access".to_owned(),
            ));
        }
        Ok(())
    }

    #[tracing::instrument(name = "apps.authorize_file", skip_all, fields(app_id = %receipt.entity().entity_id, file_id = %file), err)]
    async fn authorize_file(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        file: Uuid,
    ) -> Result<(), AppError> {
        let (_, _, version) = self.admitted(&receipt).await?;
        if !version.manifest.shows_file(file) {
            return Err(AppError::Undeclared(
                "this app did not declare that it shows this file".to_owned(),
            ));
        }
        Ok(())
    }

    #[tracing::instrument(name = "apps.read_rows", skip_all, fields(app_id = %receipt.entity().entity_id, database_id = %request.database_id), err)]
    async fn read_rows(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        request: ReadAppRows,
    ) -> Result<AppRows, AppError> {
        if request.sql.trim().is_empty() || request.sql.len() > MAX_APP_SQL_BYTES {
            return Err(AppError::Invalid(format!(
                "a readRows statement is 1 to {MAX_APP_SQL_BYTES} bytes"
            )));
        }
        let (_, viewer, version) = self.admitted(&receipt).await?;
        let tables = version.manifest.read_tables(request.database_id);
        if tables.is_empty() {
            return Err(AppError::Undeclared(
                "this app did not declare that it reads this database".to_owned(),
            ));
        }
        let labeled = version.manifest.labeled_cells();
        self.data
            .read_rows(&viewer.user_id, request.database_id, &tables, &request.sql)
            .await
            .map(|rows| rows.in_shape(labeled))
            .map_err(data_error)
    }

    #[tracing::instrument(name = "apps.add_row", skip_all, fields(app_id = %receipt.entity().entity_id, database_id = %request.database_id), err)]
    async fn add_row(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        request: AddAppRow,
    ) -> Result<AppRowWritten, AppError> {
        self.write(
            receipt,
            request.database_id,
            RowWrite::Add {
                table_id: request.table_id,
                cells: request.cells,
            },
        )
        .await
    }

    #[tracing::instrument(name = "apps.update_row", skip_all, fields(app_id = %receipt.entity().entity_id, database_id = %request.database_id), err)]
    async fn update_row(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        request: UpdateAppRow,
    ) -> Result<AppRowWritten, AppError> {
        self.write(
            receipt,
            request.database_id,
            RowWrite::Update {
                table_id: request.table_id,
                row_id: request.row_id,
                cells: request.cells,
            },
        )
        .await
        .map(|_| AppRowWritten { row_id: None })
    }

    #[tracing::instrument(name = "apps.sample_tables", skip_all, fields(tables), err)]
    async fn sample_tables(
        &self,
        user: &MacroUserIdStr<'static>,
        manifest: &AppManifest,
    ) -> Result<Vec<TableSample>, AppError> {
        let tables = sampled_tables(manifest);
        tracing::Span::current().record("tables", tables.len());
        if tables.is_empty() {
            return Ok(Vec::new());
        }
        self.data
            .sample_tables(user, &tables, manifest.labeled_cells())
            .await
            .map_err(data_error)
    }

    #[tracing::instrument(name = "apps.actions", skip_all, fields(app_id = %receipt.entity().entity_id), err)]
    async fn actions(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<AppActions, AppError> {
        let (stored, viewer, _) = self.load(&receipt).await?;
        let version = self
            .version_of(stored.app.id, stored.app.current_version)
            .await?;
        let consented = self
            .consented(stored.app.id, &version, &viewer.user_id)
            .await?;
        let mut tables: Vec<(Uuid, Uuid)> = Vec::new();
        for declared in &version.manifest.writes {
            for table in &declared.table_ids {
                if !tables.contains(&(declared.database_id, *table)) {
                    tables.push((declared.database_id, *table));
                }
            }
        }
        tables.truncate(MAX_SAMPLED_TABLES);
        // Only the columns are used: no row of the sample leaves here.
        let samples = if tables.is_empty() {
            Vec::new()
        } else {
            self.data
                .sample_tables(&viewer.user_id, &tables, version.manifest.labeled_cells())
                .await
                .inspect_err(|error| tracing::warn!(error = ?error, "app tables could not be described"))
                .unwrap_or_default()
        };
        Ok(AppActions {
            app_id: stored.app.id,
            name: stored.app.name,
            version: version.version,
            consented,
            actions: super::actions::listed(&version.manifest, &version.queries, &samples),
        })
    }

    #[tracing::instrument(name = "apps.me", skip_all, fields(app_id = %receipt.entity().entity_id), err)]
    async fn me(&self, receipt: EntityAccessReceipt<ViewAccessLevel>) -> Result<AppViewer, AppError> {
        // The viewer's own identity: the access and team checks, no consent.
        let (_, viewer, _) = self.load(&receipt).await?;
        let name = self.repo.user_name(&viewer.user_id).await.map_err(internal)?;
        Ok(AppViewer::of(&viewer.user_id, name))
    }

    #[tracing::instrument(name = "apps.run_action", skip_all, fields(app_id = %receipt.entity().entity_id, action = %name), err)]
    async fn run_action(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        name: &str,
        request: RunAppAction,
        acting_bot: Option<bot_id::BotId>,
    ) -> Result<AppActionRun, AppError> {
        use super::actions::{action_cells, builtin_cells, builtin_row, builtin_target};
        // Whose change this is: the agent the caller authenticated, else the
        // one the receipt names, else the viewer's own.
        let bot = acting_bot.or_else(|| receipt_bot(&receipt));
        let (_, viewer, version) = self.admitted(&receipt).await?;
        let manifest = &version.manifest;
        let labeled = manifest.labeled_cells();
        // Who "the viewer" is comes from the signed-in person, never the page.
        let wants_name = manifest
            .actions
            .iter()
            .find(|action| action.name == name)
            .is_some_and(super::actions::needs_viewer_name)
            || ((name == BUILTIN_ADD_ROW || name == BUILTIN_UPDATE_ROW)
                && request.input.get("cells").is_some_and(|cells| {
                    cells.as_object().is_some_and(|cells| {
                        cells
                            .values()
                            .any(|value| super::actions::viewer_part(value).is_some())
                    })
                }));
        let person = AppViewer::of(
            &viewer.user_id,
            if wants_name {
                self.repo.user_name(&viewer.user_id).await.map_err(internal)?
            } else {
                None
            },
        );
        let input = &request.input;
        let ran = |row_id: Option<Uuid>, changed: Option<Uuid>| AppActionRun {
            action: name.to_owned(),
            row_id,
            changed_row_id: changed,
            result: None,
            task_id: None,
        };
        if let Some(action) = manifest
            .actions
            .iter()
            .find(|action| action.name == name && action.kind == AppActionKind::CreateTask)
        {
            if !manifest.create_tasks {
                return Err(AppError::Undeclared(
                    "this app did not declare that it creates tasks".to_owned(),
                ));
            }
            let (app, _, _) = receipt_parts(&receipt)?;
            let task = super::actions::action_task(action, app, input)?;
            let task_id = self
                .tasks
                .create_task(
                    &viewer.user_id,
                    NewAppTask {
                        team_id: viewer.team_id,
                        acting_bot: bot,
                        ..task
                    },
                )
                .await
                .map_err(data_error)?;
            return Ok(AppActionRun {
                task_id: Some(task_id),
                ..ran(None, None)
            });
        }
        if let Some(action) = manifest.actions.iter().find(|action| action.name == name) {
            let Some((database_id, table_id)) = action.target() else {
                return Err(AppError::Invalid(format!(
                    "action {name:?} names no table; edit the app"
                )));
            };
            let table = self
                .action_table(&viewer.user_id, database_id, table_id, labeled)
                .await?;
            let (cells, row) = action_cells(action, &table, input, &person)?;
            let write = match row {
                None => RowWrite::Add { table_id, cells },
                Some(row_id) => RowWrite::Update {
                    table_id,
                    row_id,
                    cells,
                },
            };
            let written = self
                .action_write(&viewer, bot, manifest, database_id, write)
                .await?;
            return Ok(match row {
                None => ran(written, None),
                Some(row_id) => ran(None, Some(row_id)),
            });
        }
        if name == BUILTIN_ADD_ROW || name == BUILTIN_UPDATE_ROW {
            let (database, table_id) = builtin_target(manifest, input)?;
            let table = self
                .action_table(&viewer.user_id, database, table_id, labeled)
                .await?;
            let cells = builtin_cells(&table, input, &person)?;
            if name == BUILTIN_ADD_ROW {
                let written = self
                    .action_write(&viewer, bot, manifest, database, RowWrite::Add { table_id, cells })
                    .await?;
                return Ok(ran(written, None));
            }
            let row_id = builtin_row(input)?;
            self.action_write(
                &viewer,
                bot,
                manifest,
                database,
                RowWrite::Update {
                    table_id,
                    row_id,
                    cells,
                },
            )
            .await?;
            return Ok(ran(None, Some(row_id)));
        }
        let Some(named) = version.queries.iter().find(|query| query.name == name) else {
            return Err(AppError::ActionNotFound(name.to_owned()));
        };
        if !query_declared(&named.query.source, manifest) {
            return Err(AppError::Undeclared(format!(
                "query {name:?} reads {} this app does not declare",
                source_words(&named.query.source)
            )));
        }
        let result = self
            .query
            .run(&viewer, &named.query)
            .await
            .map_err(|error| match error {
                QueryError::Invalid(_) => AppError::InvalidQuery {
                    name: named.name.clone(),
                    source: error,
                },
                QueryError::Listing(_) => internal(error),
            })?;
        Ok(AppActionRun {
            result: Some(serde_json::to_value(result).map_err(internal)?),
            ..ran(None, None)
        })
    }

    #[tracing::instrument(name = "apps.run_query", skip_all, fields(app_id = %receipt.entity().entity_id), err)]
    async fn run_query(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        name: &str,
    ) -> Result<QueryResult, AppError> {
        let (_, viewer, version) = self.admitted(&receipt).await?;
        let manifest = version.manifest;
        let named = version
            .queries
            .into_iter()
            .find(|query| query.name == name)
            .ok_or_else(|| AppError::QueryNotFound(name.to_owned()))?;
        // Saved queries were checked on save; one saved before manifests
        // existed was not, so it is checked again here.
        if !query_declared(&named.query.source, &manifest) {
            return Err(AppError::Undeclared(format!(
                "query {name:?} reads {} this app does not declare",
                source_words(&named.query.source)
            )));
        }
        self.query
            .run(&viewer, &named.query)
            .await
            .map_err(|error| match error {
                QueryError::Invalid(_) => AppError::InvalidQuery {
                    name: named.name,
                    source: error,
                },
                QueryError::Listing(_) => internal(error),
            })
    }
}
