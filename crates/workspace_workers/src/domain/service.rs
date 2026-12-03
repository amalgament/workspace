//! The workers domain service: the item, its versions, consent and the
//! team's switch. Running a worker is [`super::run`].
//!
//! Access is two gates, both checked on every read and write: the
//! `entity_access` receipt for the worker, and the team rule. A worker
//! belongs to its creator's team and only that team's members can open or
//! run it.

#[cfg(test)]
mod test;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use chrono::Utc;
use entity_access::domain::models::{
    AccessError, AccessLevel, EditAccessLevel, EntityAccessReceipt, EntityPermission,
    OwnerAccessLevel, RequiredPermission, TeamRole, ViewAccessLevel,
};
use entity_access::domain::ports::{AccessibleWorkers, EntityAccessService};
use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;
use workspace_apps::domain::models::DeclaredDatabase;

use super::models::{
    CreateWorker, DeclaredPipeline, MAX_MANIFEST_ACTIONS, MAX_MANIFEST_APPS,
    MAX_MANIFEST_CONNECTIONS, MAX_MANIFEST_DATABASES, MAX_MANIFEST_FIELDS, MAX_MANIFEST_OPERATIONS,
    MAX_MANIFEST_PIPELINES, MAX_MANIFEST_TABLES, MAX_NAME_CHARS, MAX_NOTE_CHARS, MAX_SLUG_BYTES,
    MAX_SOURCE_BYTES, UpdateWorker, Worker, WorkerConsent, WorkerControls, WorkerDetail,
    WorkerError, WorkerManifest, WorkerSendLimit, WorkerSharing, WorkerSummary, WorkerVersion,
    WorkerVersionDetail, WorkerVersionSummary, held_worker_action,
};
use super::ports::{StoredWorker, WorkerData, WorkerRepo, WorkerService};
use super::run::models::{WORKER_SENDS_PER_DAY_CEILING, WORKER_SENDS_PER_DAY_DEFAULT};
use super::run::ports::{NoCrm, WorkerCrm};
use crm::domain::feed::{FeedError, FeedOrigin};
use custom_connections::domain::ports::{ConnectionTeams, NoConnections};

/// The workers service over its repository, access checks and the
/// workspace data manifests declare.
pub struct WorkerServiceImpl<Repo, Access, Data> {
    pub(super) repo: Repo,
    pub(super) access: Arc<Access>,
    data: Data,
    connections: Arc<dyn ConnectionTeams>,
    crm: Arc<dyn WorkerCrm>,
}

impl<Repo, Access, Data> WorkerServiceImpl<Repo, Access, Data> {
    /// The service. Until [`Self::with_connections`], a manifest naming a
    /// custom connection is refused; until [`Self::with_crm`], one naming a
    /// CRM pipeline is.
    pub fn new(repo: Repo, access: Arc<Access>, data: Data) -> Self {
        Self {
            repo,
            access,
            data,
            connections: Arc::new(NoConnections),
            crm: Arc::new(NoCrm),
        }
    }

    /// The same service, checking a manifest's CRM pipelines against `crm`.
    #[must_use]
    pub fn with_crm(mut self, crm: Arc<dyn WorkerCrm>) -> Self {
        self.crm = crm;
        self
    }

    /// The same service, checking a manifest's custom connections against
    /// `connections`.
    #[must_use]
    pub fn with_connections(mut self, connections: Arc<dyn ConnectionTeams>) -> Self {
        self.connections = connections;
        self
    }
}

/// A worker's send limit with the range it may be set in.
fn send_limit(limit: i32) -> WorkerSendLimit {
    WorkerSendLimit {
        limit,
        default: WORKER_SENDS_PER_DAY_DEFAULT,
        ceiling: WORKER_SENDS_PER_DAY_CEILING,
    }
}

pub(super) fn internal(error: impl std::error::Error + Send + Sync + 'static) -> WorkerError {
    WorkerError::Internal(rootcause::Report::new(error).into_dynamic())
}

pub(super) fn access_error(error: AccessError) -> WorkerError {
    match error {
        AccessError::Unauthorized | AccessError::UnauthorizedWithMessage(_) => {
            WorkerError::Forbidden
        }
        AccessError::NotFound(_) => WorkerError::NotFound,
        other => WorkerError::Access(other),
    }
}

pub(super) fn check_name(name: &str) -> Result<String, WorkerError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return Err(WorkerError::Invalid(format!(
            "a worker name is 1 to {MAX_NAME_CHARS} characters"
        )));
    }
    Ok(name.to_owned())
}

pub(super) fn check_note(note: Option<&str>, default: &str) -> Result<String, WorkerError> {
    let note = note.map(str::trim).filter(|note| !note.is_empty());
    let note = note.unwrap_or(default);
    if note.chars().count() > MAX_NOTE_CHARS {
        return Err(WorkerError::Invalid(format!(
            "a version note is at most {MAX_NOTE_CHARS} characters"
        )));
    }
    Ok(note.to_owned())
}

pub(super) fn check_source(source: &str) -> Result<(), WorkerError> {
    if source.trim().is_empty() || source.len() > MAX_SOURCE_BYTES {
        return Err(WorkerError::Invalid(format!(
            "a worker's code is 1 to {MAX_SOURCE_BYTES} bytes"
        )));
    }
    Ok(())
}

/// Refuse a manifest that cannot be stored as asked, before any lookup.
/// Whether `slug` is 1 to [`MAX_SLUG_BYTES`] of `allowed` characters.
fn slug_ok(slug: &str, allowed: impl Fn(char) -> bool) -> bool {
    !slug.is_empty() && slug.len() <= MAX_SLUG_BYTES && slug.chars().all(allowed)
}

/// The connected apps a manifest names: each once, each with 1 to
/// [`MAX_MANIFEST_ACTIONS`] actions, slugs in the provider's own case.
fn check_connections_shape(manifest: &WorkerManifest) -> Result<(), WorkerError> {
    if manifest.connections.len() > MAX_MANIFEST_APPS {
        return Err(WorkerError::Invalid(format!(
            "a manifest names at most {MAX_MANIFEST_APPS} connected apps"
        )));
    }
    let mut seen = HashSet::new();
    for declared in &manifest.connections {
        if !slug_ok(&declared.app, |c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-'
        }) {
            return Err(WorkerError::Invalid(format!(
                "connected app {:?} is not an app slug (lower case letters, digits, _ and -)",
                declared.app
            )));
        }
        if !seen.insert(declared.app.as_str()) {
            return Err(WorkerError::Invalid(format!(
                "the manifest names connected app {} twice",
                declared.app
            )));
        }
        if declared.actions.is_empty() || declared.actions.len() > MAX_MANIFEST_ACTIONS {
            return Err(WorkerError::Invalid(format!(
                "connected app {} in the manifest names 1 to {MAX_MANIFEST_ACTIONS} actions",
                declared.app
            )));
        }
        if let Some(action) = declared
            .actions
            .iter()
            .find(|action| held_worker_action(action))
        {
            return Err(WorkerError::Invalid(format!(
                "{action} is not available to apps that run on their own yet: texting, calling and enrolling people in campaigns, workflows or sequences are held for now"
            )));
        }
        if let Some(action) = declared.actions.iter().find(|action| {
            !slug_ok(action, |c| {
                c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'
            })
        }) {
            return Err(WorkerError::Invalid(format!(
                "action {action:?} of {} is not an action slug (upper case letters, digits and _)",
                declared.app
            )));
        }
    }
    Ok(())
}

fn check_manifest_shape(manifest: &WorkerManifest) -> Result<(), WorkerError> {
    check_connections_shape(manifest)?;
    for (verb, list) in [("reads", &manifest.reads), ("writes", &manifest.writes)] {
        if list.len() > MAX_MANIFEST_DATABASES {
            return Err(WorkerError::Invalid(format!(
                "a manifest {verb} at most {MAX_MANIFEST_DATABASES} databases"
            )));
        }
        let mut seen = HashSet::new();
        for declared in list {
            if !seen.insert(declared.database_id) {
                return Err(WorkerError::Invalid(format!(
                    "the manifest {verb} database {} twice",
                    declared.database_id
                )));
            }
            if declared.table_ids.is_empty() || declared.table_ids.len() > MAX_MANIFEST_TABLES {
                return Err(WorkerError::Invalid(format!(
                    "database {} in the manifest's {verb} names 1 to {MAX_MANIFEST_TABLES} tables",
                    declared.database_id
                )));
            }
        }
    }
    if manifest.pipelines.len() > MAX_MANIFEST_PIPELINES {
        return Err(WorkerError::Invalid(format!(
            "a manifest names at most {MAX_MANIFEST_PIPELINES} pipelines"
        )));
    }
    let mut seen = HashSet::new();
    for declared in &manifest.pipelines {
        if !seen.insert(declared.pipeline_id) {
            return Err(WorkerError::Invalid(format!(
                "the manifest names pipeline {} twice",
                declared.pipeline_id
            )));
        }
        if declared.fields.is_empty() || declared.fields.len() > MAX_MANIFEST_FIELDS {
            return Err(WorkerError::Invalid(format!(
                "pipeline {} in the manifest names 1 to {MAX_MANIFEST_FIELDS} fields",
                declared.pipeline_id
            )));
        }
    }
    if manifest.custom_connections.len() > MAX_MANIFEST_CONNECTIONS {
        return Err(WorkerError::Invalid(format!(
            "a manifest names at most {MAX_MANIFEST_CONNECTIONS} connections"
        )));
    }
    let mut seen = HashSet::new();
    if let Some(twice) = manifest
        .custom_connections
        .iter()
        .find(|connection| !seen.insert(**connection))
    {
        return Err(WorkerError::Invalid(format!(
            "the manifest names connection {twice} twice"
        )));
    }
    if manifest.custom_operations.len() > MAX_MANIFEST_OPERATIONS {
        return Err(WorkerError::Invalid(format!(
            "a manifest names at most {MAX_MANIFEST_OPERATIONS} custom connection changes"
        )));
    }
    let mut seen = HashSet::new();
    for operation in &manifest.custom_operations {
        if !manifest.custom_connections.contains(&operation.connection) {
            return Err(WorkerError::Invalid(format!(
                "customOperations names connection {}, which customConnections does not list",
                operation.connection
            )));
        }
        if !seen.insert((
            operation.connection,
            operation.method,
            operation.path.as_str(),
        )) {
            return Err(WorkerError::Invalid(format!(
                "the manifest names the change {} {} twice",
                operation.method, operation.path
            )));
        }
    }
    Ok(())
}

/// The worker id, the authenticated person and their level from a receipt.
pub(super) fn receipt_parts<P: RequiredPermission>(
    receipt: &EntityAccessReceipt<P>,
) -> Result<(Uuid, MacroUserIdStr<'static>, AccessLevel), WorkerError> {
    let id = receipt
        .entity()
        .entity_id
        .parse::<Uuid>()
        .map_err(|_| WorkerError::NotFound)?;
    // Workers run as a person: bots and internal callers have no rights.
    let user = receipt
        .acting_user_id()
        .cloned()
        .ok_or(WorkerError::Forbidden)?;
    let level = match receipt.entity_permission() {
        EntityPermission::AccessLevel { access_level } => *access_level,
        _ => return Err(WorkerError::Forbidden),
    };
    Ok((id, user, level))
}

/// Whether `user` may run `version` as themselves now: they wrote it, or
/// they allowed exactly its manifest's rights.
pub(super) fn consented(
    version: &WorkerVersion,
    consent: Option<&WorkerConsent>,
    user: &MacroUserIdStr<'_>,
) -> bool {
    version.created_by == user.as_ref()
        || consent.is_some_and(|consent| consent.rights == version.manifest.rights())
}

/// Whether `user` approved `version` to run unattended as them. Writing a
/// version never counts, since the AI writes as the person it works for.
pub(super) fn approved_unattended(
    version: &WorkerVersion,
    consent: Option<&WorkerConsent>,
) -> bool {
    consent.is_some_and(|consent| {
        consent.approved_version == Some(version.version)
            && consent.rights == version.manifest.rights()
    })
}

fn detail(
    stored: StoredWorker,
    version: WorkerVersion,
    access: AccessLevel,
    consent: Option<&WorkerConsent>,
    viewer: &MacroUserIdStr<'_>,
) -> WorkerDetail {
    let consented = consented(&version, consent, viewer);
    let approved_unattended = approved_unattended(&version, consent);
    let StoredWorker {
        worker,
        sharing,
        project_id,
        webhook,
    } = stored;
    WorkerDetail {
        id: worker.id,
        name: worker.name,
        owner_id: worker.user_id.as_ref().to_owned(),
        team_id: worker.team_id,
        sharing,
        access,
        version: version.version,
        source: version.source,
        manifest: version.manifest,
        author_id: version.created_by,
        consented,
        approved_unattended,
        webhook_enabled: webhook,
        note: version.note,
        created_at: worker.created_at,
        updated_at: worker.updated_at,
        project_id,
    }
}

/// What an edit of a project-built worker's code is told.
const PROJECT_BUILT: &str = "this app's code lives in a code project, so it changes when the \
    project's files change, not here. Change the project's files, or bring back an earlier \
    version from the project";

/// The team rule: a team worker opens only for that team's members, a
/// teamless one only for its owner.
pub(super) fn on_team(worker: &Worker, user: &MacroUserIdStr<'_>, user_team: Option<Uuid>) -> bool {
    match worker.team_id {
        Some(team) => user_team == Some(team),
        None => worker.user_id.as_ref() == user.as_ref(),
    }
}

impl<Repo, Access, Data> WorkerServiceImpl<Repo, Access, Data>
where
    Repo: WorkerRepo,
    Access: EntityAccessService + AccessibleWorkers,
    Data: WorkerData,
{
    /// Check a manifest against what `saver` can open, and fill in the
    /// names a consent card shows.
    pub(super) async fn checked_manifest(
        &self,
        saver: &MacroUserIdStr<'static>,
        team: Uuid,
        manifest: WorkerManifest,
    ) -> Result<WorkerManifest, WorkerError> {
        check_manifest_shape(&manifest)?;
        // A worker calls only its own team's connections.
        for connection in &manifest.custom_connections {
            let on_team = self
                .connections
                .on_team(*connection, team)
                .await
                .map_err(|error| {
                    WorkerError::Internal(rootcause::Report::new(error).into_dynamic())
                })?;
            if !on_team {
                return Err(WorkerError::Invalid(format!(
                    "connection {connection} does not exist on this worker's team"
                )));
            }
        }
        // Each change is one of its connection's confirmed operations, with
        // the connection's own description, which is what a person allows.
        let mut custom_operations = Vec::with_capacity(manifest.custom_operations.len());
        for declared in &manifest.custom_operations {
            let operations = self
                .connections
                .operations(declared.connection, team)
                .await
                .map_err(|error| {
                    WorkerError::Internal(rootcause::Report::new(error).into_dynamic())
                })?
                .unwrap_or_default();
            let operation = operations
                .iter()
                .find(|operation| {
                    operation.method == declared.method && operation.path == declared.path
                })
                .ok_or_else(|| {
                    WorkerError::Invalid(format!(
                        "{} {} is not one of connection {}'s confirmed changes",
                        declared.method, declared.path, declared.connection
                    ))
                })?;
            if operation.reaches_people {
                return Err(WorkerError::Invalid(format!(
                    "{} {} reaches people; messaging or texting people through a custom connection isn't available",
                    declared.method, declared.path
                )));
            }
            custom_operations.push(crate::domain::models::DeclaredOperation {
                description: operation.description.clone(),
                ..declared.clone()
            });
        }
        // Each pipeline is one the saver may change entries of, on the
        // worker's team, and each field one of its fields a feed may set;
        // the pipeline's and the fields' own names are what a person allows.
        let mut pipelines = Vec::with_capacity(manifest.pipelines.len());
        for declared in &manifest.pipelines {
            let origin = FeedOrigin {
                user: saver.clone(),
                team,
                worker_id: None,
                run_id: None,
                source: None,
            };
            let facts = self
                .crm
                .pipeline_facts(&origin, declared.pipeline_id)
                .await
                .map_err(|error| match error {
                    FeedError::Invalid(reason) | FeedError::Refused(reason) => {
                        WorkerError::Invalid(format!(
                            "pipeline {} cannot be declared: {reason}",
                            declared.pipeline_id
                        ))
                    }
                    FeedError::Internal(report) => WorkerError::Internal(report),
                })?;
            let mut fields: Vec<String> = Vec::with_capacity(declared.fields.len());
            let mut field_ids = Vec::with_capacity(declared.fields.len());
            for field in &declared.fields {
                let wanted = field.trim().to_lowercase();
                let (id, name) = facts
                    .fields
                    .iter()
                    .find(|(_, name)| name.trim().to_lowercase() == wanted)
                    .ok_or_else(|| {
                        WorkerError::Invalid(format!(
                            "\"{}\" is not a field of pipeline \"{}\" that an app can set. Those are: {}",
                            field.trim(),
                            facts.name,
                            facts
                                .fields
                                .iter()
                                .map(|(_, name)| name.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ))
                    })?;
                if !field_ids.contains(id) {
                    fields.push(name.clone());
                    field_ids.push(*id);
                }
            }
            pipelines.push(DeclaredPipeline {
                pipeline_id: declared.pipeline_id,
                fields,
                create: declared.create,
                name: facts.name,
                field_ids,
            });
        }
        let manifest = WorkerManifest {
            custom_operations,
            pipelines,
            ..manifest
        };
        if manifest.reads.is_empty() && manifest.writes.is_empty() {
            return Ok(manifest);
        }
        let connections = manifest.connections.clone();
        // A worker reaches only its own team's databases, even one shared to
        // the saver from elsewhere.
        for declared in manifest.reads.iter().chain(&manifest.writes) {
            if !self
                .repo
                .database_on_team(declared.database_id, team)
                .await
                .map_err(internal)?
            {
                return Err(WorkerError::Invalid(format!(
                    "database {} does not belong to this worker's team",
                    declared.database_id
                )));
            }
        }
        let openable: HashMap<Uuid, _> = self
            .data
            .openable_databases(saver)
            .await
            .map_err(WorkerError::Internal)?
            .into_iter()
            .map(|database| (database.id, database))
            .collect();
        let fill = |list: Vec<DeclaredDatabase>| {
            list.into_iter()
                .map(|declared| {
                    let database = openable.get(&declared.database_id).ok_or_else(|| {
                        WorkerError::Invalid(format!(
                            "database {} does not exist or you cannot open it",
                            declared.database_id
                        ))
                    })?;
                    if let Some(table) = declared
                        .table_ids
                        .iter()
                        .find(|table| !database.table_ids.contains(table))
                    {
                        return Err(WorkerError::Invalid(format!(
                            "table {table} is not a table of database {}",
                            declared.database_id
                        )));
                    }
                    Ok(DeclaredDatabase {
                        name: database.name.clone(),
                        ..declared
                    })
                })
                .collect::<Result<Vec<_>, WorkerError>>()
        };
        Ok(WorkerManifest {
            reads: fill(manifest.reads)?,
            writes: fill(manifest.writes)?,
            connections,
            custom_connections: manifest.custom_connections,
            custom_operations: manifest.custom_operations,
            crm_contacts: manifest.crm_contacts,
            pipelines: manifest.pipelines,
        })
    }

    pub(super) async fn team_info(
        &self,
        user: &MacroUserIdStr<'_>,
    ) -> Result<Option<entity_access::domain::models::UserTeamInfo>, WorkerError> {
        self.access.get_user_team(user).await.map_err(access_error)
    }

    pub(super) async fn team_of(
        &self,
        user: &MacroUserIdStr<'_>,
    ) -> Result<Option<Uuid>, WorkerError> {
        Ok(self.team_info(user).await?.map(|team| team.team_id))
    }

    /// Load the receipt's worker and apply the team rule.
    pub(super) async fn load<P: RequiredPermission>(
        &self,
        receipt: &EntityAccessReceipt<P>,
    ) -> Result<(StoredWorker, MacroUserIdStr<'static>, AccessLevel), WorkerError> {
        let (id, user, level) = receipt_parts(receipt)?;
        let stored = self
            .repo
            .get(id)
            .await
            .map_err(internal)?
            .ok_or(WorkerError::NotFound)?;
        let user_team = self.team_of(&user).await?;
        if !on_team(&stored.worker, &user, user_team) {
            return Err(WorkerError::OtherTeam);
        }
        Ok((stored, user, level))
    }

    pub(super) async fn version_of(
        &self,
        id: Uuid,
        version: i32,
    ) -> Result<WorkerVersion, WorkerError> {
        self.repo
            .get_version(id, version)
            .await
            .map_err(internal)?
            .ok_or(WorkerError::VersionNotFound(version))
    }

    pub(super) async fn consent_of(
        &self,
        id: Uuid,
        user: &MacroUserIdStr<'_>,
    ) -> Result<Option<WorkerConsent>, WorkerError> {
        self.repo.get_consent(id, user).await.map_err(internal)
    }

    /// The worker as it stands now, for `viewer` at `access`.
    async fn current(
        &self,
        id: Uuid,
        access: AccessLevel,
        viewer: &MacroUserIdStr<'_>,
    ) -> Result<WorkerDetail, WorkerError> {
        let stored = self
            .repo
            .get(id)
            .await
            .map_err(internal)?
            .ok_or(WorkerError::NotFound)?;
        let version = self.version_of(id, stored.worker.current_version).await?;
        let consent = self.consent_of(id, viewer).await?;
        Ok(detail(stored, version, access, consent.as_ref(), viewer))
    }

    /// Save `source` and a checked `manifest` as the version after
    /// `current`.
    async fn save_version(
        &self,
        id: Uuid,
        current: i32,
        source: String,
        manifest: WorkerManifest,
        note: String,
        user: &MacroUserIdStr<'_>,
    ) -> Result<(), WorkerError> {
        let version = WorkerVersion {
            version: current + 1,
            source,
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
                .ok_or(WorkerError::NotFound)?;
            return Err(WorkerError::Stale {
                base: current,
                current: now.worker.current_version,
            });
        }
        Ok(())
    }

    /// The team `user` may switch: theirs, when they own or administer it.
    async fn administered_team(&self, user: &MacroUserIdStr<'_>) -> Result<Uuid, WorkerError> {
        match self.team_info(user).await? {
            Some(team) if matches!(team.role, TeamRole::Owner | TeamRole::Admin) => {
                Ok(team.team_id)
            }
            Some(_) => Err(WorkerError::Forbidden),
            None => Err(WorkerError::NoTeam),
        }
    }
}

impl<Repo, Access, Data> WorkerService for WorkerServiceImpl<Repo, Access, Data>
where
    Repo: WorkerRepo,
    Access: EntityAccessService + AccessibleWorkers,
    Data: WorkerData,
{
    #[tracing::instrument(name = "workers.create", skip_all, fields(worker_id), err)]
    async fn create(
        &self,
        creator: MacroUserIdStr<'static>,
        request: CreateWorker,
    ) -> Result<WorkerDetail, WorkerError> {
        let name = check_name(&request.name)?;
        check_source(&request.source)?;
        // Every worker belongs to a team, so its team can always stop it.
        let team = self.team_of(&creator).await?.ok_or(WorkerError::NoTeam)?;
        let team_id = Some(team);
        let manifest = self
            .checked_manifest(&creator, team, request.manifest)
            .await?;
        let note = check_note(request.note.as_deref(), "Created")?;
        let sharing = request.sharing.unwrap_or(WorkerSharing::Private);
        let now = Utc::now();
        let worker = Worker {
            id: Uuid::now_v7(),
            name,
            user_id: creator.clone(),
            team_id,
            current_version: 1,
            created_at: now,
            updated_at: now,
        };
        tracing::Span::current().record("worker_id", tracing::field::display(worker.id));
        let first = WorkerVersion {
            version: 1,
            source: request.source,
            manifest,
            note,
            created_by: creator.as_ref().to_owned(),
            created_at: now,
        };
        self.repo
            .create(&worker, &first, sharing)
            .await
            .map_err(internal)?;
        Ok(detail(
            StoredWorker {
                worker,
                sharing,
                project_id: None,
                webhook: false,
            },
            first,
            AccessLevel::Owner,
            None,
            &creator,
        ))
    }

    #[tracing::instrument(name = "workers.get", skip_all, fields(worker_id = %receipt.entity().entity_id), err)]
    async fn get(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<WorkerDetail, WorkerError> {
        let (stored, viewer, access) = self.load(&receipt).await?;
        let id = stored.worker.id;
        let version = self.version_of(id, stored.worker.current_version).await?;
        let consent = self.consent_of(id, &viewer).await?;
        Ok(detail(stored, version, access, consent.as_ref(), &viewer))
    }

    #[tracing::instrument(name = "workers.update", skip_all, fields(worker_id = %receipt.entity().entity_id), err)]
    async fn update(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        request: UpdateWorker,
    ) -> Result<WorkerDetail, WorkerError> {
        let (stored, editor, access) = self.load(&receipt).await?;
        let id = stored.worker.id;
        let current = stored.worker.current_version;
        if let Some(base) = request.base_version
            && base != current
        {
            return Err(WorkerError::Stale { base, current });
        }
        // A project-built worker has one source of truth: its project.
        if stored.project_id.is_some() && (request.source.is_some() || request.manifest.is_some()) {
            return Err(WorkerError::Invalid(PROJECT_BUILT.to_owned()));
        }
        let name = request.name.as_deref().map(check_name).transpose()?;
        if let Some(source) = &request.source {
            check_source(source)?;
        }
        let note = check_note(request.note.as_deref(), "Edited")?;
        if let Some(sharing) = request.sharing
            && sharing != stored.sharing
        {
            // Sharing is the owner's decision alone.
            if access != AccessLevel::Owner {
                return Err(WorkerError::Forbidden);
            }
            let team_id = stored.worker.team_id.ok_or(WorkerError::NoTeam)?;
            self.repo
                .set_sharing(id, team_id, sharing)
                .await
                .map_err(internal)?;
        }
        if request.source.is_some() || request.manifest.is_some() {
            let previous = self.version_of(id, current).await?;
            // The saver vouches for what the new version reaches, so it is
            // checked against what they can open, even when kept as it was.
            let team = stored.worker.team_id.ok_or(WorkerError::NoTeam)?;
            let manifest = self
                .checked_manifest(&editor, team, request.manifest.unwrap_or(previous.manifest))
                .await?;
            self.save_version(
                id,
                current,
                request.source.unwrap_or(previous.source),
                manifest,
                note,
                &editor,
            )
            .await?;
        }
        if let Some(name) = name
            && !self.repo.rename(id, &name).await.map_err(internal)?
        {
            return Err(WorkerError::NotFound);
        }
        self.current(id, access, &editor).await
    }

    #[tracing::instrument(name = "workers.versions", skip_all, fields(worker_id = %receipt.entity().entity_id), err)]
    async fn versions(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<Vec<WorkerVersionSummary>, WorkerError> {
        let (stored, _, _) = self.load(&receipt).await?;
        let current = stored.worker.current_version;
        Ok(self
            .repo
            .list_versions(stored.worker.id)
            .await
            .map_err(internal)?
            .into_iter()
            .map(|version| WorkerVersionSummary {
                current: version.version == current,
                version: version.version,
                note: version.note,
                created_by: version.created_by,
                created_at: version.created_at,
            })
            .collect())
    }

    async fn support_seat(&self, user: MacroUserIdStr<'static>) -> Result<bool, WorkerError> {
        self.repo.is_support_seat(&user).await.map_err(internal)
    }

    #[tracing::instrument(name = "workers.version", skip_all, fields(worker_id = %receipt.entity().entity_id, version), err)]
    async fn version(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        version: i32,
    ) -> Result<WorkerVersionDetail, WorkerError> {
        let (stored, _, _) = self.load(&receipt).await?;
        let found = self.version_of(stored.worker.id, version).await?;
        Ok(WorkerVersionDetail {
            current: found.version == stored.worker.current_version,
            version: found.version,
            source: found.source,
            manifest: found.manifest,
            note: found.note,
            created_by: found.created_by,
            created_at: found.created_at,
        })
    }

    #[tracing::instrument(name = "workers.restore", skip_all, fields(worker_id = %receipt.entity().entity_id), err)]
    async fn restore(
        &self,
        receipt: EntityAccessReceipt<EditAccessLevel>,
        version: i32,
    ) -> Result<WorkerDetail, WorkerError> {
        let (stored, editor, access) = self.load(&receipt).await?;
        let id = stored.worker.id;
        let current = stored.worker.current_version;
        let earlier = self.version_of(id, version).await?;
        // Restoring the current version changes nothing, so a repeated
        // restore never stacks copies.
        if version != current {
            if stored.project_id.is_some() {
                return Err(WorkerError::Invalid(PROJECT_BUILT.to_owned()));
            }
            let team = stored.worker.team_id.ok_or(WorkerError::NoTeam)?;
            let manifest = self
                .checked_manifest(&editor, team, earlier.manifest)
                .await?;
            self.save_version(
                id,
                current,
                earlier.source,
                manifest,
                format!("Restored version {version}"),
                &editor,
            )
            .await?;
        }
        self.current(id, access, &editor).await
    }

    #[tracing::instrument(name = "workers.delete", skip_all, fields(worker_id = %receipt.entity().entity_id), err)]
    async fn delete(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
    ) -> Result<(), WorkerError> {
        let (stored, _, _) = self.load(&receipt).await?;
        if !self.repo.delete(stored.worker.id).await.map_err(internal)? {
            return Err(WorkerError::NotFound);
        }
        Ok(())
    }

    #[tracing::instrument(name = "workers.send_limit", skip_all, err)]
    async fn send_limit(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<WorkerSendLimit, WorkerError> {
        let (stored, _, _) = self.load(&receipt).await?;
        let limit = self
            .repo
            .send_limit(stored.worker.id)
            .await
            .map_err(internal)?
            .ok_or(WorkerError::NotFound)?;
        Ok(send_limit(limit))
    }

    #[tracing::instrument(name = "workers.set_send_limit", skip_all, err)]
    async fn set_send_limit(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
        limit: i32,
    ) -> Result<WorkerSendLimit, WorkerError> {
        if !(1..=WORKER_SENDS_PER_DAY_CEILING).contains(&limit) {
            return Err(WorkerError::Invalid(format!(
                "a worker's daily send limit is from 1 to {WORKER_SENDS_PER_DAY_CEILING}"
            )));
        }
        let (stored, _, _) = self.load(&receipt).await?;
        if !self
            .repo
            .set_send_limit(stored.worker.id, limit)
            .await
            .map_err(internal)?
        {
            return Err(WorkerError::NotFound);
        }
        Ok(send_limit(limit))
    }

    #[tracing::instrument(name = "workers.list", skip_all, err)]
    async fn list(&self, user: MacroUserIdStr<'static>) -> Result<Vec<WorkerSummary>, WorkerError> {
        let grants: BTreeMap<Uuid, AccessLevel> = self
            .access
            .accessible_workers(&user)
            .await
            .map_err(access_error)?
            .into_iter()
            .collect();
        let ids: Vec<Uuid> = grants.keys().copied().collect();
        let user_team = self.team_of(&user).await?;
        let mut summaries: Vec<WorkerSummary> = self
            .repo
            .list(&ids)
            .await
            .map_err(internal)?
            .into_iter()
            .filter(|worker| on_team(worker, &user, user_team))
            .filter_map(|worker| {
                grants.get(&worker.id).map(|access| WorkerSummary {
                    id: worker.id,
                    name: worker.name,
                    owner_id: worker.user_id.as_ref().to_owned(),
                    access: *access,
                    created_at: worker.created_at,
                    updated_at: worker.updated_at,
                })
            })
            .collect();
        summaries.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(summaries)
    }

    #[tracing::instrument(name = "workers.consent", skip_all, fields(worker_id = %receipt.entity().entity_id, unattended), err)]
    async fn consent(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        version: i32,
        unattended: bool,
    ) -> Result<WorkerDetail, WorkerError> {
        let (stored, viewer, access) = self.load(&receipt).await?;
        let id = stored.worker.id;
        let current = stored.worker.current_version;
        if version != current {
            return Err(WorkerError::Stale {
                base: version,
                current,
            });
        }
        // A support seat never approves code to run unattended as itself.
        if unattended && self.repo.is_support_seat(&viewer).await.map_err(internal)? {
            return Err(WorkerError::SupportSeat);
        }
        let shown = self.version_of(id, current).await?;
        let previous = self.consent_of(id, &viewer).await?;
        let consent = WorkerConsent {
            rights: shown.manifest.rights(),
            // Allowing without approving keeps an earlier approval only
            // while it is for this same version.
            approved_version: if unattended {
                Some(current)
            } else {
                previous
                    .and_then(|previous| previous.approved_version)
                    .filter(|approved| *approved == current)
            },
        };
        self.repo
            .set_consent(id, &viewer, &consent)
            .await
            .map_err(internal)?;
        Ok(detail(stored, shown, access, Some(&consent), &viewer))
    }

    #[tracing::instrument(name = "workers.controls", skip_all, err)]
    async fn controls(&self, user: MacroUserIdStr<'static>) -> Result<WorkerControls, WorkerError> {
        let team = self.team_of(&user).await?.ok_or(WorkerError::NoTeam)?;
        Ok(WorkerControls {
            paused: self.repo.paused(team).await.map_err(internal)?,
        })
    }

    #[tracing::instrument(name = "workers.set_controls", skip_all, fields(paused = controls.paused), err)]
    async fn set_controls(
        &self,
        user: MacroUserIdStr<'static>,
        controls: WorkerControls,
    ) -> Result<WorkerControls, WorkerError> {
        let team = self.administered_team(&user).await?;
        self.repo
            .set_paused(team, controls.paused, &user)
            .await
            .map_err(internal)?;
        Ok(controls)
    }
}
