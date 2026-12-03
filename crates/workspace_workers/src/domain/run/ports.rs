//! What running a worker needs, and what it offers.

use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use workspace_apps::domain::models::{
    AddAppRow, AppRowUpserted, AppRowWritten, AppRows, ReadAppRows, UpdateAppRow, UpsertAppRow,
};

use custom_connections::domain::models::{
    FetchRequest, FetchResponse, SignatureVerdict, VerifySignature,
};

use crm::domain::feed::{
    ContactUpserted, CrmFeedService, EntryUpserted, FeedError, FeedOrigin, PipelineFacts,
    UpsertContact, UpsertEntry,
};

use super::models::{
    Admission, ConnectionAnswer, ConnectionCall, ConnectionFailure, ConnectionGate,
    ConnectionOutcome, ConnectionSlot, CrmSlot, Finished, MeterRefusal, MeterRequest, MeterVerdict,
    NewConnectionCall, NewRun, OutsideCall, OutsideGate, ProgramRun, RunAs, RunClaims, RunProfile,
    RunStatus, StartRun, WorkerRun,
};
use crate::domain::models::WorkerError;

/// A run whose meter was not told how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsettledRun {
    /// The run.
    pub id: Uuid,
    /// Whose rights it used.
    pub run_as: String,
    /// Its charge.
    pub charge: Option<Uuid>,
    /// Whether the sandbox started.
    pub started: bool,
}

/// A held lock on one key. While it is held, nobody else gets the same
/// key's lock; `release` lets the next holder in, and dropping it unreleased
/// (a cancelled call) lets them in soon after.
pub trait KeyLock: Send {
    /// Let the next holder in.
    fn release(self) -> impl Future<Output = ()> + Send;
}

/// Worker run persistence, including the limits that need every team run
/// counted at once.
pub trait WorkerRunRepo: Send + Sync + 'static {
    /// The adapter's error.
    type Err: std::error::Error + Send + Sync + 'static;

    /// The lock [`Self::lock_key`] hands out.
    type KeyLock: KeyLock;

    /// Wait for, then hold, the lock on `key` within `scope` (a table), so
    /// two upserts of the same key never both find no row and both add one.
    /// It holds across processes that share the database.
    fn lock_key(
        &self,
        scope: Uuid,
        key: &str,
    ) -> impl Future<Output = Result<Self::KeyLock, Self::Err>> + Send;

    /// Store `run` as running when the team and worker limits leave room
    /// for it, or as refused with the reason; nothing when its routine
    /// firing already has a run. Counting and storing happen
    /// under one team lock, so two runs never both take the last slot.
    fn admit(
        &self,
        run: &NewRun,
        profile: RunProfile,
    ) -> impl Future<Output = Result<Admission, Self::Err>> + Send;

    /// Store `run` as refused or skipped before it was admitted; false when
    /// its routine firing already has a run, and nothing was stored.
    fn record_unstarted(
        &self,
        run: &NewRun,
        profile: RunProfile,
        status: RunStatus,
        reason: &str,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Record the meter's charge, before the code starts.
    fn set_charge(
        &self,
        run: Uuid,
        charge: Uuid,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Record how a running run ended; false when it was not running.
    fn finish(
        &self,
        run: Uuid,
        finished: &Finished,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Record that the meter was told how the run ended.
    fn mark_metered(&self, run: Uuid) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// One run.
    fn get(&self, run: Uuid) -> impl Future<Output = Result<Option<WorkerRun>, Self::Err>> + Send;

    /// Count one workspace call of a running run; false when it is no
    /// longer running or reached `max`.
    fn count_call(
        &self,
        run: Uuid,
        max: i32,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Take a slot for one connected-app call of a running run and record
    /// it as pending, or answer the limit that stopped it: the run's own
    /// calls (`run_max`) and the worker's
    /// calls today (and, for an action not known to be read-only, its
    /// calls that may make changes). Checked and taken under the run's row
    /// lock in one transaction, so concurrent calls never pass a limit.
    fn take_connection_call(
        &self,
        call: &NewConnectionCall,
        run_max: i32,
    ) -> impl Future<Output = Result<ConnectionSlot, Self::Err>> + Send;

    /// Count one CRM write of a running run, or answer the limit that
    /// stopped it: the run's own writes (`run_max`) and the worker's writes
    /// today. Checked and taken under the run's row lock in one
    /// transaction, so concurrent writes never pass a limit.
    fn take_crm_write(
        &self,
        run: Uuid,
        worker: Uuid,
        run_max: i32,
    ) -> impl Future<Output = Result<CrmSlot, Self::Err>> + Send;

    /// Record how a pending connected-app call ended.
    fn finish_connection_call(
        &self,
        id: Uuid,
        outcome: ConnectionOutcome,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// A worker's runs, newest first; only `run_as`'s when set.
    fn list(
        &self,
        worker: Uuid,
        run_as: Option<&str>,
        limit: i64,
    ) -> impl Future<Output = Result<Vec<WorkerRun>, Self::Err>> + Send;

    /// End runs still marked running that started before `before` (their
    /// host stopped), and answer them.
    fn end_abandoned(
        &self,
        before: DateTime<Utc>,
    ) -> impl Future<Output = Result<Vec<Uuid>, Self::Err>> + Send;

    /// Ended runs whose meter was not told.
    fn unsettled(&self) -> impl Future<Output = Result<Vec<UnsettledRun>, Self::Err>> + Send;

    /// Drop the input, result, error and logs of runs created before
    /// `before`; the rows stay for limits and audit. Answers how many.
    fn purge(&self, before: DateTime<Utc>) -> impl Future<Output = Result<u64, Self::Err>> + Send;
}

/// The worker run meter. Object-safe (`Arc<dyn>`) so hosts can wire the
/// platform's without the run service knowing its type.
#[async_trait]
pub trait WorkerRunMeter: Send + Sync + 'static {
    /// Ask before anything starts. An error refuses the run.
    async fn admit(&self, request: &MeterRequest) -> Result<MeterVerdict, rootcause::Report>;

    /// Settle a run the meter admitted: `ran` once the sandbox started,
    /// whatever happened after.
    async fn finish(
        &self,
        caller: &MacroUserIdStr<'static>,
        charge: Option<Uuid>,
        ran: bool,
    ) -> Result<(), rootcause::Report>;
}

/// Refuses every run: what a host gets until it wires a real meter.
#[derive(Debug, Clone, Copy, Default)]
pub struct RefuseEveryRun;

#[async_trait]
impl WorkerRunMeter for RefuseEveryRun {
    async fn admit(&self, _request: &MeterRequest) -> Result<MeterVerdict, rootcause::Report> {
        // Final, not a passing refusal: a host with no meter never runs one.
        Ok(MeterVerdict::Refused(MeterRefusal::NotLinked))
    }

    async fn finish(
        &self,
        _caller: &MacroUserIdStr<'static>,
        _charge: Option<Uuid>,
        _ran: bool,
    ) -> Result<(), rootcause::Report> {
        Ok(())
    }
}

/// The outside-action meter `worker.fetch` is admitted through, the same
/// one as every other outside action, so no call is unmetered.
/// Object-safe (`Arc<dyn>`) so hosts wire the platform's.
#[async_trait]
pub trait WorkerOutsideMeter: Send + Sync + 'static {
    /// Ask before the call is made. An error refuses it.
    async fn admit(&self, call: &OutsideCall) -> Result<OutsideGate, rootcause::Report>;

    /// Settle an admitted call's charge: `succeeded` when a response came
    /// back.
    async fn finish(&self, user: &MacroUserIdStr<'static>, charge: Uuid, succeeded: bool);
}

/// One custom-connection change that names a person to reach, to hold for
/// its person's approval (owner decision, 2026-11-25: held, not refused).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonWrite {
    /// Whose rights the run uses; only they approve it.
    pub user: MacroUserIdStr<'static>,
    /// What the approval page shows and the hold is bound to: the host,
    /// method, path, the fields sent and who they reach.
    pub call: Value,
    /// One sentence for the page and the inbox note.
    pub summary: String,
}

/// Whether a held person write may go out now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersonWriteVerdict {
    /// The person approved this exact call: send it, once.
    Send,
    /// Not sent: waiting for the person, declined, or no way to ask. The
    /// text says which, plainly.
    NotSent(String),
}

/// Holds custom-connection changes that name a person until that person's
/// account holder approves the exact call in the workspace. Object safe
/// (`Arc<dyn>`) so the host wires its held-actions store.
#[async_trait]
pub trait PersonWriteHolds: Send + Sync + 'static {
    /// Hold `write`, or answer for the same call held before.
    async fn admit(&self, write: &PersonWrite) -> PersonWriteVerdict;
}

/// Told when a host wired no holds.
pub const NO_PERSON_WRITE_HOLDS: &str = "Nothing was sent. This change names a person to reach (such as phone, email or to), and their approval could not be asked for here.";

/// Holds nothing: such a change is not sent. What a host gets until it
/// wires its holds.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoPersonWriteHolds;

#[async_trait]
impl PersonWriteHolds for NoPersonWriteHolds {
    async fn admit(&self, _write: &PersonWrite) -> PersonWriteVerdict {
        PersonWriteVerdict::NotSent(NO_PERSON_WRITE_HOLDS.to_owned())
    }
}

/// Refuses every outside call: what a host gets until it wires the meter.
#[derive(Debug, Clone, Copy, Default)]
pub struct RefuseOutsideCalls;

#[async_trait]
impl WorkerOutsideMeter for RefuseOutsideCalls {
    async fn admit(&self, _call: &OutsideCall) -> Result<OutsideGate, rootcause::Report> {
        Ok(OutsideGate::Refuse(
            "Nothing was sent. Calls to outside apps are not available on this server.".to_owned(),
        ))
    }

    async fn finish(&self, _user: &MacroUserIdStr<'static>, _charge: Uuid, _succeeded: bool) {}
}

/// Connected apps for running workers: whether an action may make
/// changes, the do-not-contact check, the outside-action meter, and the
/// provider call. Object-safe so hosts wire their connection store,
/// provider and meter without the run service knowing their types.
#[async_trait]
pub trait WorkerConnections: Send + Sync + 'static {
    /// Whether the provider marks `action` of `app` read-only; `None` when
    /// it does not say or cannot answer, which callers treat as a write.
    async fn read_only(&self, app: &str, action: &str) -> Option<bool>;

    /// The do-not-contact check every connected-app call an agent makes
    /// passes (`tool` as `<app>:<action>`): `Err` with the reason to show
    /// when it may not be sent. Fails closed.
    async fn check_send(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        arguments: &Value,
    ) -> Result<(), String>;

    /// The do-not-contact check for a write through a custom connection
    /// (`tool` as `custom_connection:<host> <METHOD> <path>`, `arguments`
    /// its query and body fields): like [`Self::check_send`], and refused
    /// outright when the host has no gate to check with. Fails closed.
    async fn check_fetch_send(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        arguments: &Value,
    ) -> Result<(), String> {
        self.check_send(user, tool, arguments).await
    }

    /// Admit the call with the outside-action meter, as a person's call or
    /// an unattended one. An error means the meter could not answer.
    async fn admit(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        unattended: bool,
    ) -> Result<ConnectionGate, rootcause::Report>;

    /// Settle an admitted, charged call: charged when it succeeded.
    async fn finish(&self, user: &MacroUserIdStr<'static>, charge: String, succeeded: bool);

    /// Run `action` on `user`'s own live connection to `app`.
    async fn execute(
        &self,
        user: &MacroUserIdStr<'static>,
        app: &str,
        action: &str,
        arguments: &Value,
    ) -> Result<ConnectionAnswer, ConnectionFailure>;

    /// An unsubscribe link for a send from `team` to `recipient`
    /// (`crm::domain::dnd::unsubscribe`): `Ok(None)` when the host makes
    /// none, `Err` with the text to show when it could not, and then
    /// nothing is sent. Hosts without links send without a footer.
    async fn unsubscribe_link(
        &self,
        _team: Uuid,
        _recipient: &str,
    ) -> Result<Option<::crm::domain::dnd::unsubscribe::UnsubscribeLink>, String> {
        Ok(None)
    }
}

/// No connected apps: what a host gets until it wires its own.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoConnections;

#[async_trait]
impl WorkerConnections for NoConnections {
    async fn read_only(&self, _app: &str, _action: &str) -> Option<bool> {
        None
    }

    async fn check_send(
        &self,
        _user: &MacroUserIdStr<'static>,
        _tool: &str,
        _arguments: &Value,
    ) -> Result<(), String> {
        Err("connected apps are not available on this server".to_owned())
    }

    async fn admit(
        &self,
        _user: &MacroUserIdStr<'static>,
        _tool: &str,
        _unattended: bool,
    ) -> Result<ConnectionGate, rootcause::Report> {
        Ok(ConnectionGate::Refuse(
            "connected apps are not available on this server".to_owned(),
        ))
    }

    async fn finish(&self, _user: &MacroUserIdStr<'static>, _charge: String, _succeeded: bool) {}

    async fn execute(
        &self,
        _user: &MacroUserIdStr<'static>,
        _app: &str,
        _action: &str,
        _arguments: &Value,
    ) -> Result<ConnectionAnswer, ConnectionFailure> {
        Err(ConnectionFailure::Unavailable)
    }
}

/// The team's CRM for running workers: contacts and pipeline entries,
/// written as the person the run acts for with their own permissions.
/// Object-safe so hosts wire their CRM without the run service knowing its
/// types; every [`CrmFeedService`] is one.
#[async_trait]
pub trait WorkerCrm: Send + Sync + 'static {
    /// See [`CrmFeedService::pipeline_facts`].
    async fn pipeline_facts(
        &self,
        origin: &FeedOrigin,
        pipeline: Uuid,
    ) -> Result<PipelineFacts, FeedError>;

    /// See [`CrmFeedService::upsert_contact`].
    async fn upsert_contact(
        &self,
        origin: &FeedOrigin,
        request: UpsertContact,
    ) -> Result<ContactUpserted, FeedError>;

    /// See [`CrmFeedService::hold_contact`].
    async fn hold_contact(
        &self,
        origin: &FeedOrigin,
        request: &UpsertContact,
    ) -> Result<(), FeedError>;

    /// See [`CrmFeedService::upsert_entry`].
    async fn upsert_entry(
        &self,
        origin: &FeedOrigin,
        request: UpsertEntry,
    ) -> Result<EntryUpserted, FeedError>;
}

#[async_trait]
impl<Feed: CrmFeedService> WorkerCrm for Feed {
    async fn pipeline_facts(
        &self,
        origin: &FeedOrigin,
        pipeline: Uuid,
    ) -> Result<PipelineFacts, FeedError> {
        CrmFeedService::pipeline_facts(self, origin, pipeline).await
    }

    async fn upsert_contact(
        &self,
        origin: &FeedOrigin,
        request: UpsertContact,
    ) -> Result<ContactUpserted, FeedError> {
        CrmFeedService::upsert_contact(self, origin, request).await
    }

    async fn hold_contact(
        &self,
        origin: &FeedOrigin,
        request: &UpsertContact,
    ) -> Result<(), FeedError> {
        CrmFeedService::hold_contact(self, origin, request).await
    }

    async fn upsert_entry(
        &self,
        origin: &FeedOrigin,
        request: UpsertEntry,
    ) -> Result<EntryUpserted, FeedError> {
        CrmFeedService::upsert_entry(self, origin, request).await
    }
}

/// No CRM: what a host gets until it wires its own. Every call is refused.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoCrm;

impl NoCrm {
    fn refused() -> FeedError {
        FeedError::Refused("The CRM is not available on this server.".to_owned())
    }
}

#[async_trait]
impl WorkerCrm for NoCrm {
    async fn pipeline_facts(
        &self,
        _origin: &FeedOrigin,
        _pipeline: Uuid,
    ) -> Result<PipelineFacts, FeedError> {
        Err(Self::refused())
    }

    async fn upsert_contact(
        &self,
        _origin: &FeedOrigin,
        _request: UpsertContact,
    ) -> Result<ContactUpserted, FeedError> {
        Err(Self::refused())
    }

    async fn hold_contact(
        &self,
        _origin: &FeedOrigin,
        _request: &UpsertContact,
    ) -> Result<(), FeedError> {
        Err(Self::refused())
    }

    async fn upsert_entry(
        &self,
        _origin: &FeedOrigin,
        _request: UpsertEntry,
    ) -> Result<EntryUpserted, FeedError> {
        Err(Self::refused())
    }
}

/// Why a run token was refused.
#[derive(Debug, thiserror::Error)]
pub enum RunTokenError {
    /// Not a worker run token, or not valid.
    #[error("not a valid worker run token")]
    Invalid,
    /// It expired.
    #[error("the worker run token expired")]
    Expired,
}

/// Run-only credentials. Object-safe so hosts wire their signing keys.
pub trait RunTokens: Send + Sync + 'static {
    /// A token for one run, valid for `lifetime`.
    fn mint(&self, claims: &RunClaims, lifetime: Duration) -> Result<String, rootcause::Report>;

    /// The claims of a token this host minted, once its signature, kid,
    /// issuer and expiry check.
    fn verify(&self, token: &str) -> Result<RunClaims, RunTokenError>;
}

/// One program, as the run service hands it to the sandbox.
#[derive(Debug, Clone)]
pub struct Program {
    /// The run.
    pub run_id: Uuid,
    /// The ES module.
    pub source: String,
    /// Passed to `main`.
    pub input: Value,
    /// The run token for the worker routes.
    pub token: String,
    /// Its time limit.
    pub time_limit: Duration,
}

/// The sandbox. Object-safe so hosts wire their executor.
#[async_trait]
pub trait ProgramRunner: Send + Sync + 'static {
    /// Run `program` to its end, or until `cancel`.
    async fn run(&self, program: Program, cancel: CancellationToken) -> ProgramRun;
}

/// Running workers and serving their calls.
pub trait WorkerRunService: Send + Sync + 'static {
    /// Run the worker's current version as `run_as` and wait for it.
    /// Refusals before the code starts are stored and answered as a run
    /// with status refused or skipped, except a caller with no right to the
    /// worker at all, which is an error.
    fn run(
        &self,
        worker_id: Uuid,
        run_as: RunAs,
        request: StartRun,
    ) -> impl Future<Output = Result<WorkerRun, WorkerError>> + Send;

    /// [`Self::run`] under a run id the caller chose, so it can answer that
    /// id before the run ends (a webhook answers its sender at once). The
    /// id must not name a stored run. The run record keeps `kept_input` in
    /// place of the program's input when given (a webhook keeps the body's
    /// hash and size, never the body).
    fn run_with_id(
        &self,
        run_id: Uuid,
        worker_id: Uuid,
        run_as: RunAs,
        request: StartRun,
        kept_input: Option<Value>,
    ) -> impl Future<Output = Result<WorkerRun, WorkerError>> + Send;

    /// Whether `owner` may make `worker_id` a routine of theirs: it exists,
    /// they can open it on its team, and they are not a support seat.
    /// Approval of a version is checked when it runs, not here.
    fn check_routine(
        &self,
        worker_id: Uuid,
        owner: &MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<(), WorkerError>> + Send;

    /// A worker's runs `viewer` may read, newest first: their own, or every
    /// run when they own or administer the team.
    fn runs(
        &self,
        worker_id: Uuid,
        viewer: MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<Vec<WorkerRun>, WorkerError>> + Send;

    /// One run, when `viewer` may read it.
    fn get_run(
        &self,
        run_id: Uuid,
        viewer: MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<WorkerRun, WorkerError>> + Send;

    /// Read rows of a declared table, for a running run.
    fn read_rows(
        &self,
        token: &str,
        run_id: Uuid,
        request: ReadAppRows,
    ) -> impl Future<Output = Result<AppRows, WorkerError>> + Send;

    /// Add a row to a declared table, for a running run.
    fn add_row(
        &self,
        token: &str,
        run_id: Uuid,
        request: AddAppRow,
    ) -> impl Future<Output = Result<AppRowWritten, WorkerError>> + Send;

    /// Change a row of a declared table, for a running run.
    fn update_row(
        &self,
        token: &str,
        run_id: Uuid,
        request: UpdateAppRow,
    ) -> impl Future<Output = Result<AppRowWritten, WorkerError>> + Send;

    /// Change the row of a declared table whose key column holds the key
    /// cell's value, or add it when none does, for a running run. Two
    /// upserts of the same key never both add a row. Counts as one call.
    fn upsert_row(
        &self,
        token: &str,
        run_id: Uuid,
        request: UpsertAppRow,
    ) -> impl Future<Output = Result<AppRowUpserted, WorkerError>> + Send;

    /// Call an outside API through one of the manifest's custom
    /// connections, for a running run: admitted through the outside-action
    /// meter before anything is sent. Counts as one call.
    fn fetch(
        &self,
        token: &str,
        run_id: Uuid,
        request: FetchRequest,
    ) -> impl Future<Output = Result<FetchResponse, WorkerError>> + Send;

    /// Check a delivery's signature against one of the manifest's
    /// `signing_secret` connections, for a running run. Nothing is sent
    /// anywhere and the secret never reaches the program. Counts as one
    /// call.
    fn verify_signature(
        &self,
        token: &str,
        run_id: Uuid,
        request: VerifySignature,
    ) -> impl Future<Output = Result<SignatureVerdict, WorkerError>> + Send;
    /// Run one action of a connected app declared in the manifest, on the
    /// running person's own connection, for a running run of the worker's
    /// owner.
    fn call_connection(
        &self,
        token: &str,
        run_id: Uuid,
        request: ConnectionCall,
    ) -> impl Future<Output = Result<ConnectionAnswer, WorkerError>> + Send;

    /// Find a person among the team's CRM contacts or add them, for a
    /// running run whose manifest declares contacts. Counts as one call and
    /// one CRM write.
    fn upsert_contact(
        &self,
        token: &str,
        run_id: Uuid,
        request: UpsertContact,
    ) -> impl Future<Output = Result<ContactUpserted, WorkerError>> + Send;

    /// Change the entry of a declared pipeline whose key field holds the
    /// key, setting only declared fields, for a running run. Two upserts of
    /// one key never both add an entry. Counts as one call and one CRM
    /// write.
    fn upsert_entry(
        &self,
        token: &str,
        run_id: Uuid,
        request: UpsertEntry,
    ) -> impl Future<Output = Result<EntryUpserted, WorkerError>> + Send;

    /// End abandoned runs, settle the meter for runs whose settlement did
    /// not land, and drop old run contents.
    fn sweep(&self) -> impl Future<Output = Result<(), WorkerError>> + Send;
}
