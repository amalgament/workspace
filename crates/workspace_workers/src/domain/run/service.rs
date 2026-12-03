//! The run service: who a run acts as, the checks before anything starts,
//! the meter, the sandbox, and the worker routes a running program calls.

mod crm;
#[cfg(test)]
mod test;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bot_id::BotId;
use chrono::Utc;
use entity_access::domain::models::TeamRole;
use entity_access::domain::ports::EntityAccessService;
use macro_user_id::user_id::MacroUserIdStr;
use model_entity::EntityType;
use serde_json::Value;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use workspace_apps::domain::models::{
    AddAppRow, AppDataError, AppRowUpserted, AppRowWritten, AppRows, MAX_APP_CELLS,
    MAX_APP_SQL_BYTES, ReadAppRows, RowWrite, UpdateAppRow, UpsertAppRow, upsert_key,
    upsert_key_text,
};

use super::models::{
    Admission, AdmittedCall, ConnectionAnswer, ConnectionCall, ConnectionFailure, ConnectionGate,
    ConnectionOutcome, ConnectionSlot, Finished, MAX_CALLS_IN_FLIGHT,
    MAX_CONNECTION_ARGUMENT_BYTES, MAX_DEPTH, MAX_KEPT_BYTES, MeterRefusal, MeterRequest,
    MeterVerdict, NewConnectionCall, NewRun, RETENTION, RunAs, RunClaims, RunProfile, RunProgram,
    RunStatus, StartRun, TOKEN_MARGIN, WorkerRun,
};
use super::models::{OutsideCall, OutsideGate};
use super::ports::{
    KeyLock, NoConnections, NoCrm, NoPersonWriteHolds, PersonWrite, PersonWriteHolds,
    PersonWriteVerdict, Program, ProgramRunner, RefuseOutsideCalls, RunTokens, WorkerConnections,
    WorkerCrm, WorkerOutsideMeter, WorkerRunMeter, WorkerRunRepo, WorkerRunService,
};
use crate::domain::models::{MAX_SLUG_BYTES, WorkerError, WorkerVersion, held_worker_action};
use crate::domain::ports::{WorkerData, WorkerRepo};
use crate::domain::service::{access_error, approved_unattended, consented, internal, on_team};
use ::crm::domain::feed::{ContactUpserted, EntryUpserted, UpsertContact, UpsertEntry};
use custom_connections::domain::models::{
    FetchError, FetchRequest, FetchResponse, SignatureVerdict, VerifySignature,
};
use custom_connections::domain::ports::{ConnectionFetch, NoConnections as NoCustomConnections};

/// Most runs one list answers.
const LIST_LIMIT: i64 = 100;
/// How long past the longest time limit a run may stay marked running
/// before the sweeper treats its host as gone.
const ABANDONED_AFTER: chrono::TimeDelta = chrono::TimeDelta::minutes(7);

/// The run service over worker and run storage, access checks, the
/// workspace data, the meter, run tokens and the sandbox.
pub struct WorkerRunServiceImpl<Repo, Runs, Access, Data> {
    repo: Repo,
    runs: Runs,
    access: Arc<Access>,
    data: Data,
    meter: Arc<dyn WorkerRunMeter>,
    tokens: Arc<dyn RunTokens>,
    runner: Arc<dyn ProgramRunner>,
    /// Connected apps; none until a host wires its own.
    connections: Arc<dyn WorkerConnections>,
    /// Calls through custom connections.
    custom_connections: Arc<dyn ConnectionFetch>,
    /// Admits each of those calls.
    outside: Arc<dyn WorkerOutsideMeter>,
    /// Holds those that name a person for their approval.
    person_writes: Arc<dyn PersonWriteHolds>,
    /// The team's CRM; none until a host wires its own.
    crm: Arc<dyn WorkerCrm>,
    /// Runs on this host, so the team switch can stop them.
    live: Mutex<HashMap<Uuid, CancellationToken>>,
    /// Each run's workspace calls in flight on this host.
    calls: CallGate,
}

/// Lets at most [`MAX_CALLS_IN_FLIGHT`] workspace calls of one run proceed
/// at once; the rest wait their turn. A run's entry lives only while one of
/// its calls holds or waits for a slot.
#[derive(Default)]
struct CallGate {
    runs: Mutex<HashMap<Uuid, Arc<Semaphore>>>,
}

impl CallGate {
    fn runs(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Arc<Semaphore>>> {
        self.runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Wait for one of `run_id`'s call slots.
    async fn enter(&self, run_id: Uuid) -> CallSlot<'_> {
        let semaphore = self
            .runs()
            .entry(run_id)
            .or_insert_with(|| Arc::new(Semaphore::new(MAX_CALLS_IN_FLIGHT)))
            .clone();
        // Built before waiting, so a call dropped while it waits still
        // clears the run's entry.
        let mut slot = CallSlot {
            gate: self,
            run_id,
            semaphore,
            permit: None,
        };
        // The semaphore is never closed, so this only waits.
        slot.permit = slot.semaphore.clone().acquire_owned().await.ok();
        slot
    }
}

/// One call's slot; dropping it frees the slot.
struct CallSlot<'a> {
    gate: &'a CallGate,
    run_id: Uuid,
    semaphore: Arc<Semaphore>,
    permit: Option<OwnedSemaphorePermit>,
}

impl Drop for CallSlot<'_> {
    fn drop(&mut self) {
        self.permit.take();
        let mut runs = self.gate.runs();
        // Every clone is taken under this lock, so two references (the map's
        // and this one) mean no other call holds or waits for this run.
        if Arc::strong_count(&self.semaphore) == 2 {
            runs.remove(&self.run_id);
        }
    }
}

impl<Repo, Runs, Access, Data> WorkerRunServiceImpl<Repo, Runs, Access, Data> {
    /// The service. `meter` decides whether runs may start; hosts that have
    /// none wire [`super::ports::RefuseEveryRun`].
    pub fn new(
        repo: Repo,
        runs: Runs,
        access: Arc<Access>,
        data: Data,
        meter: Arc<dyn WorkerRunMeter>,
        tokens: Arc<dyn RunTokens>,
        runner: Arc<dyn ProgramRunner>,
    ) -> Self {
        Self {
            repo,
            runs,
            access,
            data,
            meter,
            tokens,
            runner,
            connections: Arc::new(NoConnections),
            custom_connections: Arc::new(NoCustomConnections),
            outside: Arc::new(RefuseOutsideCalls),
            person_writes: Arc::new(NoPersonWriteHolds),
            crm: Arc::new(NoCrm),
            live: Mutex::new(HashMap::new()),
            calls: CallGate::default(),
        }
    }

    /// The service with `connections` serving connected-app calls.
    pub fn with_connections(mut self, connections: Arc<dyn WorkerConnections>) -> Self {
        self.connections = connections;
        self
    }

    /// The same service, writing contacts and pipeline entries through
    /// `crm`. Without this, every `worker.crm` and `worker.pipeline` call is
    /// refused.
    #[must_use]
    pub fn with_crm(mut self, crm: Arc<dyn WorkerCrm>) -> Self {
        self.crm = crm;
        self
    }

    /// The same service, calling through custom connections with
    /// `custom_connections`, each call admitted by `outside`. Without this,
    /// every `worker.fetch` is refused.
    #[must_use]
    pub fn with_custom_connections(
        mut self,
        custom_connections: Arc<dyn ConnectionFetch>,
        outside: Arc<dyn WorkerOutsideMeter>,
    ) -> Self {
        self.custom_connections = custom_connections;
        self.outside = outside;
        self
    }

    /// The same service, holding custom-connection changes that name a
    /// person for that person's approval with `holds`. Without this, such
    /// a change is never sent.
    #[must_use]
    pub fn with_person_write_holds(mut self, holds: Arc<dyn PersonWriteHolds>) -> Self {
        self.person_writes = holds;
        self
    }
}

/// The held form of a change that names a person: what it reaches and
/// where, bound exactly (host, method, path with its values, and every field
/// sent).
fn person_write(
    call: &AdmittedCall,
    prepared: &custom_connections::domain::ports::PreparedFetch,
) -> PersonWrite {
    let arguments = prepared.reaching_arguments();
    let (emails, phones) = reachable_values(&arguments);
    let mut fields = Vec::new();
    collect_keys(&arguments, &mut fields);
    fields.sort();
    fields.dedup();
    let reaches: Vec<String> = emails.into_iter().chain(phones).collect();
    let summary = format!(
        "{} {} on {}, sending {}{}",
        prepared.method(),
        prepared.path(),
        prepared.host(),
        if fields.is_empty() {
            "no fields".to_owned()
        } else {
            fields.join(", ")
        },
        if reaches.is_empty() {
            String::new()
        } else {
            format!(" (reaches {})", reaches.join(", "))
        },
    );
    PersonWrite {
        user: call.user.clone(),
        call: serde_json::json!({
            "connection": prepared.connection_id(),
            "host": prepared.host(),
            "method": prepared.method().to_string(),
            "path": prepared.path(),
            "placeholders": prepared.placeholder_values(),
            "fields": fields,
            "reaches": reaches,
            "body": arguments,
        }),
        summary,
    }
}

/// Every key of `value`, nested ones too.
fn collect_keys(value: &Value, into: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                into.push(key.clone());
                collect_keys(value, into);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_keys(item, into)),
        _ => {}
    }
}

/// Custom APIs can name an action in a value instead of in the URL. Refuse
/// held actions there too; a contact ID alone cannot be checked against DND.
fn has_held_action_value(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields.iter().any(|(key, value)| {
            (["action", "operation", "command", "event", "type"].contains(&key.as_str())
                && value.as_str().is_some_and(held_worker_action))
                || has_held_action_value(value)
        }),
        Value::Array(items) => items.iter().any(has_held_action_value),
        _ => false,
    }
}

/// Every email address and phone number in `value`, at any depth and under
/// any key, deduplicated. A value is a phone number when it is written like
/// one (digits, spaces, `+`, dots, dashes, brackets) and do-not-contact
/// reads it as one (`normalize_phone`); a value it cannot read (a 13-digit
/// time in milliseconds, most loan numbers) is not a phone and is no
/// refusal. No key name exempts a value: a loan number that happens to read
/// as a phone is checked, and refused only if it is a held contact's.
fn reachable_values(value: &Value) -> (Vec<String>, Vec<String>) {
    /// The number `text` is, when it is a phone number: written like one
    /// once a dialing link's scheme (`tel:`, `sms:`, `smsto:`) is taken off,
    /// and read as one by do-not-contact.
    fn phone(text: &str) -> Option<&str> {
        let text = text.trim();
        let lower = text.to_ascii_lowercase();
        let number = ["tel:", "smsto:", "sms:"]
            .iter()
            .find_map(|scheme| {
                lower
                    .starts_with(scheme)
                    .then(|| text.get(scheme.len()..).map(str::trim))
                    .flatten()
            })
            .unwrap_or(text);
        (number
            .chars()
            .all(|c| c.is_ascii_digit() || " +-.()".contains(c))
            && ::crm::domain::dnd::normalize_phone(number).is_some())
        .then_some(number)
    }
    fn email(text: &str) -> bool {
        let text = text.trim();
        text.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty()
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
                && !text.chars().any(char::is_whitespace)
        })
    }
    fn walk(value: &Value, emails: &mut Vec<String>, phones: &mut Vec<String>) {
        match value {
            Value::String(text) => {
                for part in text.split([',', ';']) {
                    let part = part.trim();
                    if email(part) {
                        if !emails.iter().any(|seen| seen == part) {
                            emails.push(part.to_owned());
                        }
                    } else if let Some(number) = phone(part)
                        && !phones.iter().any(|seen| seen == number)
                    {
                        phones.push(number.to_owned());
                    }
                }
            }
            Value::Number(number) => {
                let text = number.to_string();
                if phone(&text).is_some() && !phones.contains(&text) {
                    phones.push(text);
                }
            }
            Value::Array(items) => items.iter().for_each(|item| walk(item, emails, phones)),
            Value::Object(fields) => fields.values().for_each(|item| walk(item, emails, phones)),
            Value::Bool(_) | Value::Null => {}
        }
    }
    let mut emails = Vec::new();
    let mut phones = Vec::new();
    walk(value, &mut emails, &mut phones);
    (emails, phones)
}

/// A fetch failure as the program sees it: its class and a plain sentence.
fn fetch_error(error: FetchError) -> WorkerError {
    match error {
        FetchError::Undeclared(_) => WorkerError::Undeclared(error.to_string()),
        FetchError::ReachesPeople => WorkerError::Refused(error.to_string()),
        FetchError::NotConfirmed => WorkerError::Invalid(error.to_string()),
        FetchError::NotFound | FetchError::HostNotAllowed(_) => {
            WorkerError::Undeclared(error.to_string())
        }
        FetchError::Invalid(_) | FetchError::NotReady => WorkerError::Invalid(error.to_string()),
        FetchError::RateLimited(_)
        | FetchError::DailyLimit
        | FetchError::MessagingHost
        | FetchError::LoginEchoed => WorkerError::Refused(error.to_string()),
        FetchError::AuthFailed
        | FetchError::SignInRefused(_)
        | FetchError::Timeout
        | FetchError::TooLarge(_)
        | FetchError::Unreachable
        | FetchError::Internal => WorkerError::Upstream(error.to_string()),
    }
}

/// Told to the program when the outside-action meter cannot answer.
const METER_PAUSED: &str =
    "Nothing was sent. Actions in outside apps are paused for a moment. Try again shortly.";

/// The refusal a limit's slot answer stands for.
/// Told to the program when an email's unsubscribe link cannot be made on
/// this server; nothing was sent.
const NO_LINK: &str = "Nothing was sent: this server cannot add an unsubscribe link to email from apps that run on their own.";
/// Told to the program when the person an Outlook reply goes to cannot be
/// read; nothing was sent.
const NO_REPLY_RECIPIENT: &str = "Nothing was sent: the message this replies to could not be read to see who the reply goes to. Check the message id, or send with OUTLOOK_SEND_EMAIL.";

fn slot_refusal(slot: ConnectionSlot) -> WorkerError {
    WorkerError::Refused(
        match slot {
            ConnectionSlot::Taken(_) | ConnectionSlot::NotRunning => return WorkerError::Forbidden,
            ConnectionSlot::RunLimit => {
                "Nothing was sent. This run reached its limit of connected-app calls."
            }
            ConnectionSlot::DayLimit => {
                "Nothing was sent. This worker reached today's limit of connected-app calls. The limit resets at midnight UTC."
            }
            ConnectionSlot::SendLimit => {
                "Nothing was sent. This worker reached today's limit of emails and messages, which its owner can change. The limit resets at midnight UTC."
            }
        }
        .to_owned(),
    )
}

/// `value` as stored: itself when it fits, otherwise an outline of it.
fn kept_json(value: Value) -> (Value, bool) {
    let text = value.to_string();
    if text.len() <= MAX_KEPT_BYTES {
        return (value, false);
    }
    let preview = kept_text(&text, MAX_KEPT_BYTES / 4).0;
    (
        serde_json::json!({ "truncated": true, "bytes": text.len(), "preview": preview }),
        true,
    )
}

/// `text` cut to at most `max` bytes on a character boundary.
fn kept_text(text: &str, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text.to_owned(), false);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
}

fn already_ran() -> WorkerError {
    WorkerError::Refused("this routine firing already ran its worker".to_owned())
}

/// Run a row write under the routine whose run asked for this worker run,
/// if one did. The databases event the write publishes then carries the
/// routine, like a routine's own code step writes, so it never starts a
/// routine (`scheduled_action`'s `IncomingEvent::normalize`) and a routine
/// that runs a worker can't trigger itself through it.
async fn as_routine<F: Future>(routine_id: Option<Uuid>, write: F) -> F::Output {
    let attribution = agent_correlation::context::Attribution {
        routine_id,
        ..agent_correlation::context::Attribution::default()
    };
    agent_correlation::context::scope_attribution(attribution, write).await
}

fn data_error(error: AppDataError) -> WorkerError {
    match error {
        AppDataError::Refused(message) => WorkerError::Invalid(message),
        AppDataError::Internal(report) => WorkerError::Internal(report),
    }
}

impl<Repo, Runs, Access, Data> WorkerRunServiceImpl<Repo, Runs, Access, Data>
where
    Repo: WorkerRepo,
    Runs: WorkerRunRepo,
    Access: EntityAccessService,
    Data: WorkerData,
{
    async fn stored_run(&self, id: Uuid) -> Result<WorkerRun, WorkerError> {
        self.runs
            .get(id)
            .await
            .map_err(internal)?
            .ok_or(WorkerError::NotFound)
    }

    /// Store a run that never started and answer it.
    async fn unstarted(
        &self,
        run: &NewRun,
        profile: RunProfile,
        status: RunStatus,
        reason: &str,
    ) -> Result<WorkerRun, WorkerError> {
        if !self
            .runs
            .record_unstarted(run, profile, status, reason)
            .await
            .map_err(internal)?
        {
            return Err(already_ran());
        }
        self.stored_run(run.id).await
    }

    /// End an admitted run that never started.
    async fn end_unstarted(
        &self,
        id: Uuid,
        status: RunStatus,
        reason: &str,
    ) -> Result<WorkerRun, WorkerError> {
        self.runs
            .finish(
                id,
                &Finished {
                    status,
                    result: None,
                    error: Some(reason.to_owned()),
                    logs: None,
                    truncated: false,
                    started: false,
                    duration_ms: 0,
                },
            )
            .await
            .map_err(internal)?;
        self.stored_run(id).await
    }

    /// Tell the meter how an admitted run ended, and record that it was
    /// told; a failure leaves it for the sweeper.
    async fn settle(
        &self,
        id: Uuid,
        caller: &MacroUserIdStr<'static>,
        charge: Option<Uuid>,
        ran: bool,
    ) {
        match self.meter.finish(caller, charge, ran).await {
            Ok(()) => {
                if let Err(error) = self.runs.mark_metered(id).await {
                    tracing::warn!(error = ?error, run_id = %id, "could not record a settled run");
                }
            }
            Err(error) => {
                tracing::warn!(error = ?error, run_id = %id, "worker run settlement failed; the sweeper retries");
            }
        }
    }

    /// Whether `user` may read every run of the worker: its team's owners
    /// and admins.
    async fn reads_all_runs(
        &self,
        user: &MacroUserIdStr<'_>,
        team: Option<Uuid>,
    ) -> Result<bool, WorkerError> {
        let Some(team) = team else {
            return Ok(false);
        };
        Ok(self
            .access
            .get_user_team(user)
            .await
            .map_err(access_error)?
            .is_some_and(|info| {
                info.team_id == team && matches!(info.role, TeamRole::Owner | TeamRole::Admin)
            }))
    }

    /// Check a worker route call's token, then wait for one of the run's
    /// call slots, held until the returned slot drops. Only a valid token
    /// for this run reaches the gate.
    async fn enter_call(
        &self,
        token: &str,
        run_id: Uuid,
    ) -> Result<(RunClaims, CallSlot<'_>), WorkerError> {
        let claims = self
            .tokens
            .verify(token)
            .map_err(|_| WorkerError::Forbidden)?;
        if claims.run_id != run_id {
            return Err(WorkerError::Forbidden);
        }
        let slot = self.calls.enter(run_id).await;
        Ok((claims, slot))
    }

    /// Check a worker route call against its verified claims and stored
    /// run, count it, and answer whose rights it uses and what it may reach.
    async fn admit_call(&self, claims: RunClaims) -> Result<AdmittedCall, WorkerError> {
        let run_id = claims.run_id;
        let run = self
            .runs
            .get(run_id)
            .await
            .map_err(internal)?
            .ok_or(WorkerError::Forbidden)?;
        if run.status != RunStatus::Running
            || run.worker_id != claims.worker_id
            || run.version != claims.version
            || run.team_id != claims.team_id
            || run.run_as != claims.user
        {
            return Err(WorkerError::Forbidden);
        }
        let team = run.team_id.ok_or(WorkerError::Forbidden)?;
        if self.repo.paused(team).await.map_err(internal)? {
            self.stop_live(run_id);
            return Err(WorkerError::Paused);
        }
        if !self
            .runs
            .count_call(run_id, run.profile.max_calls())
            .await
            .map_err(internal)?
        {
            return Err(WorkerError::Refused(
                "this run reached its limit of workspace calls".to_owned(),
            ));
        }
        let version = self
            .repo
            .get_version(run.worker_id, run.version)
            .await
            .map_err(internal)?
            .ok_or(WorkerError::Forbidden)?;
        let user = MacroUserIdStr::try_from(run.run_as).map_err(|_| WorkerError::Forbidden)?;
        Ok(AdmittedCall {
            user,
            team,
            manifest: version.manifest,
            worker_id: run.worker_id,
            profile: run.profile,
            unattended: claims.unattended,
            program: claims.program,
        })
    }

    /// Refuse a database outside the worker's team, even a declared one.
    async fn on_team(&self, database: Uuid, team: Uuid) -> Result<(), WorkerError> {
        if self
            .repo
            .database_on_team(database, team)
            .await
            .map_err(internal)?
        {
            return Ok(());
        }
        Err(WorkerError::Undeclared(
            "this database does not belong to this worker's team".to_owned(),
        ))
    }

    /// `arguments` with an unsubscribe footer when the call is an email
    /// send to one person from a team; unchanged otherwise. `Err` with the
    /// text to show when the link could not be made.
    async fn footed(
        &self,
        team: Uuid,
        app: &str,
        action: &str,
        mut arguments: Value,
        email_to: Option<&str>,
    ) -> Result<Value, String> {
        let Some(recipient) = email_to else {
            return Ok(arguments);
        };
        let link = self
            .connections
            .unsubscribe_link(team, recipient)
            .await?
            .ok_or_else(|| NO_LINK.to_owned())?;
        super::unsubscribe::add_footer(app, action, &mut arguments, &link);
        Ok(arguments)
    }

    /// The one person an email call reaches, or `None` for a call that is
    /// not an email. An Outlook reply's person is read from the message it
    /// answers, through the same connection, and passes the do-not-contact
    /// check like any named recipient. `Err` with the text to show when it
    /// may not be sent.
    async fn email_recipient(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        app: &str,
        action: &str,
        arguments: &Value,
    ) -> Result<Option<String>, String> {
        use super::unsubscribe::{EmailSend, OUTLOOK_GET_MESSAGE, classify, reply_recipient};
        match classify(app, action, arguments) {
            EmailSend::NotEmail => Ok(None),
            EmailSend::To(recipient) => Ok(Some(recipient)),
            EmailSend::Refused(text) => Err(text.to_owned()),
            EmailSend::Reply { message_id } => {
                let original = self
                    .connections
                    .execute(
                        user,
                        app,
                        OUTLOOK_GET_MESSAGE,
                        &serde_json::json!({
                            "message_id": message_id,
                            "select": ["from", "replyTo"],
                        }),
                    )
                    .await
                    .ok()
                    .filter(|answer| answer.successful)
                    .ok_or_else(|| NO_REPLY_RECIPIENT.to_owned())?;
                let recipient =
                    reply_recipient(&original.data).ok_or_else(|| NO_REPLY_RECIPIENT.to_owned())?;
                self.connections
                    .check_send(user, tool, &serde_json::json!({ "to": recipient }))
                    .await?;
                Ok(Some(recipient))
            }
        }
    }

    /// Record how a connected-app call ended; a failure leaves it pending,
    /// which still counts toward its limits.
    async fn end_connection_call(&self, id: Uuid, outcome: ConnectionOutcome) {
        if let Err(error) = self.runs.finish_connection_call(id, outcome).await {
            tracing::warn!(error = ?error, call_id = %id, "could not record how a connected-app call ended");
        }
    }

    fn stop_live(&self, run_id: Uuid) {
        if let Ok(live) = self.live.lock()
            && let Some(cancel) = live.get(&run_id)
        {
            cancel.cancel();
        }
    }

    async fn write(
        &self,
        token: &str,
        run_id: Uuid,
        database: Uuid,
        write: RowWrite,
    ) -> Result<AppRowWritten, WorkerError> {
        let (table, cells) = match &write {
            RowWrite::Add { table_id, cells }
            | RowWrite::Update {
                table_id, cells, ..
            } => (*table_id, cells.len()),
        };
        if cells == 0 || cells > MAX_APP_CELLS {
            return Err(WorkerError::Invalid(format!(
                "a row write holds 1 to {MAX_APP_CELLS} cells"
            )));
        }
        let (claims, _slot) = self.enter_call(token, run_id).await?;
        let call = self.admit_call(claims).await?;
        if !call.manifest.writes_table(database, table) {
            return Err(WorkerError::Undeclared(
                "this worker did not declare that it changes this table".to_owned(),
            ));
        }
        self.on_team(database, call.team).await?;
        let row_id = as_routine(
            call.program.routine_id,
            self.data
                .write_row(&call.user, call.program.agent, database, write),
        )
        .await
        .map_err(data_error)?;
        Ok(AppRowWritten { row_id })
    }

    /// Change the row whose key column holds `key`, or add it; run only
    /// while the key's lock is held.
    async fn upsert_locked(
        &self,
        user: &MacroUserIdStr<'static>,
        agent: Option<BotId>,
        request: UpsertAppRow,
        key: &models_databases::CellValue,
    ) -> Result<AppRowUpserted, WorkerError> {
        let found = self
            .data
            .rows_with_key(
                user,
                request.database_id,
                request.table_id,
                request.key_column_id,
                key,
            )
            .await
            .map_err(data_error)?;
        // Rows written before the key was used this way may share it; the
        // oldest is the one kept up to date.
        if let Some(row_id) = found.first().copied() {
            self.data
                .write_row(
                    user,
                    agent,
                    request.database_id,
                    RowWrite::Update {
                        table_id: request.table_id,
                        row_id,
                        cells: request.cells,
                    },
                )
                .await
                .map_err(data_error)?;
            return Ok(AppRowUpserted {
                row_id,
                created: false,
            });
        }
        let row_id = self
            .data
            .write_row(
                user,
                agent,
                request.database_id,
                RowWrite::Add {
                    table_id: request.table_id,
                    cells: request.cells,
                },
            )
            .await
            .map_err(data_error)?
            .ok_or_else(|| {
                WorkerError::Internal(
                    rootcause::report!("a row add answered no row").into_dynamic(),
                )
            })?;
        Ok(AppRowUpserted {
            row_id,
            created: true,
        })
    }

    /// Whether `call`'s person may change data through a custom
    /// connection: for now, the connection's managers (the team's owners and
    /// admins) only; members' runs read. One place, so a per-connection
    /// setting can replace it.
    async fn may_write_through(&self, call: &AdmittedCall) -> Result<bool, WorkerError> {
        Ok(self
            .access
            .get_user_team(&call.user)
            .await
            .map_err(access_error)?
            .is_some_and(|info| {
                info.team_id == call.team && matches!(info.role, TeamRole::Owner | TeamRole::Admin)
            }))
    }

    /// The checks a write through a custom connection passes before the
    /// meter: who may write, no held action (texting, calling, campaign
    /// enrollment) in its path or body, and do-not-contact on everyone its
    /// query and body name. A refusal sends nothing and meters nothing.
    async fn check_fetch_write(
        &self,
        call: &AdmittedCall,
        prepared: &custom_connections::domain::ports::PreparedFetch,
    ) -> Result<(), WorkerError> {
        if !self.may_write_through(call).await? {
            return Err(WorkerError::Refused(
                "Nothing was sent. Only a team owner or admin's runs can change data through a custom connection; others can read."
                    .to_owned(),
            ));
        }
        let method = prepared.method();
        let path = prepared.path();
        let arguments = prepared.reaching_arguments();
        let mut keys = Vec::new();
        collect_keys(&arguments, &mut keys);
        let phone_recipient = keys.iter().any(|key| {
            let key = key.to_ascii_lowercase();
            key == "phone"
                || key == "phone_number"
                || key == "to_number"
                || key == "to_phone"
                || key.ends_with("_phone")
                || key.ends_with("_phones")
        });
        let path_upper = path.to_ascii_uppercase();
        if held_worker_action(&format!("{method} {path}"))
            || keys.iter().any(|key| held_worker_action(key))
            || has_held_action_value(&arguments)
            || phone_recipient
            || path_upper.contains("SENDSMS")
            || path_upper.contains("SENDTEXT")
        {
            return Err(WorkerError::Refused(
                "Nothing was sent. Texting, calling and enrolling people in campaigns, workflows or sequences are not available to apps that run on their own yet."
                    .to_owned(),
            ));
        }
        // The DND gate echoes its action in a refusal. Give it a fixed label
        // so URL paths, which can carry customer data, never enter run output.
        let tool = if ::crm::domain::dnd::outside::looks_like_send(&format!("{method} {path}")) {
            "custom_connection:SEND"
        } else {
            "custom_connection:WRITE"
        };
        self.connections
            .check_fetch_send(&call.user, tool, &arguments)
            .await
            .map_err(WorkerError::Refused)?;
        // Every email address or phone number the change carries, under any
        // name, passes do-not-contact too: refused whole when any is held or
        // cannot be checked.
        // The values in the path's placeholders count too.
        let mut scanned = arguments.clone();
        if let Value::Object(fields) = &mut scanned {
            fields.insert(
                "_path".to_owned(),
                Value::Array(
                    prepared
                        .placeholder_values()
                        .into_iter()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
        let (emails, phones) = reachable_values(&scanned);
        for (tool, key, values) in [
            ("custom_connection:SEND_EMAIL", "to_email", emails),
            ("custom_connection:SEND_SMS", "to_phone", phones),
        ] {
            if values.is_empty() {
                continue;
            }
            self.connections
                .check_fetch_send(&call.user, tool, &serde_json::json!({ key: values }))
                .await
                .map_err(WorkerError::Refused)?;
        }
        Ok(())
    }

    /// The checks before a run is admitted, as the reason it may not run.
    async fn refusal(
        &self,
        run_as: &RunAs,
        project: Option<Uuid>,
        team: Option<Uuid>,
        version: &WorkerVersion,
        consent: Option<&crate::domain::models::WorkerConsent>,
        depth: u8,
    ) -> Result<Option<&'static str>, WorkerError> {
        // A support seat may test-run as itself (its token is bound to the
        // worker's team), but nothing ever runs unattended as one.
        if let Some(owner) = run_as.unattended_owner()
            && self.repo.is_support_seat(owner).await.map_err(internal)?
        {
            return Ok(Some("a support seat cannot run workers on their own"));
        }
        if let Some(team) = team
            && self.repo.paused(team).await.map_err(internal)?
        {
            return Ok(Some("workers are paused for this team"));
        }
        // Deleting a project stops what it runs, for people and schedules
        // alike; restoring the project lets it run again.
        if let Some(project) = project
            && self.repo.project_deleted(project).await.map_err(internal)?
        {
            return Ok(Some(
                "the project this app is built from was deleted, so it no longer runs",
            ));
        }
        if depth > MAX_DEPTH {
            return Ok(Some(
                "this run was started by another worker run's changes, which is not allowed here",
            ));
        }
        if run_as.unattended_owner().is_some() && !approved_unattended(version, consent) {
            return Ok(Some(match run_as {
                RunAs::WebhookOwner { .. } => {
                    "the webhook's owner has not approved this version to run on its own"
                }
                _ => "the routine's owner has not approved this version to run on its own",
            }));
        }
        Ok(None)
    }
}

impl<Repo, Runs, Access, Data> WorkerRunService for WorkerRunServiceImpl<Repo, Runs, Access, Data>
where
    Repo: WorkerRepo,
    Runs: WorkerRunRepo,
    Access: EntityAccessService,
    Data: WorkerData,
{
    async fn run(
        &self,
        worker_id: Uuid,
        run_as: RunAs,
        request: StartRun,
    ) -> Result<WorkerRun, WorkerError> {
        self.run_with_id(Uuid::now_v7(), worker_id, run_as, request, None)
            .await
    }

    #[tracing::instrument(
        name = "workers.run",
        skip_all,
        fields(worker_id = %worker_id, run_id, trigger = request.trigger.as_ref(), status),
        err
    )]
    async fn run_with_id(
        &self,
        run_id: Uuid,
        worker_id: Uuid,
        run_as: RunAs,
        request: StartRun,
        kept_input: Option<Value>,
    ) -> Result<WorkerRun, WorkerError> {
        let user = run_as.user().clone();
        let stored = self
            .repo
            .get(worker_id)
            .await
            .map_err(internal)?
            .ok_or(WorkerError::NotFound)?;
        let project = stored.project_id;
        let worker = stored.worker;
        // Every run belongs to a team, so the team's switch can stop it.
        let team = worker.team_id.ok_or(WorkerError::NoTeam)?;
        // No grant reads as not found, so a run never reveals a worker.
        self.access
            .get_access_level(Some(&user), &worker_id.to_string(), EntityType::Worker)
            .await
            .map_err(access_error)?
            .ok_or(WorkerError::NotFound)?;
        let user_team = self
            .access
            .get_user_team(&user)
            .await
            .map_err(access_error)?
            .map(|team| team.team_id);
        if !on_team(&worker, &user, user_team) {
            return Err(WorkerError::OtherTeam);
        }
        if let Some(checked) = request.version
            && checked != worker.current_version
        {
            return Err(WorkerError::Stale {
                base: checked,
                current: worker.current_version,
            });
        }
        let version = self
            .repo
            .get_version(worker_id, worker.current_version)
            .await
            .map_err(internal)?
            .ok_or(WorkerError::VersionNotFound(worker.current_version))?;
        let consent = self
            .repo
            .get_consent(worker_id, &user)
            .await
            .map_err(internal)?;
        match &run_as {
            RunAs::Caller(_) if !consented(&version, consent.as_ref(), &user) => {
                return Err(WorkerError::Undeclared(
                    "allow this worker before it runs as you".to_owned(),
                ));
            }
            // With nobody signed in, writing or allowing a version is not
            // enough: like a routine, only the exact version the person
            // approved to run on its own runs, so new code never runs
            // unseen under an old manifest.
            RunAs::UnattendedCaller(_) => {
                if self.repo.is_support_seat(&user).await.map_err(internal)? {
                    return Err(WorkerError::SupportSeat);
                }
                if !approved_unattended(&version, consent.as_ref()) {
                    return Err(WorkerError::Undeclared(
                        "approve this version to run on its own before it runs without you \
                         signed in"
                            .to_owned(),
                    ));
                }
            }
            _ => {}
        }
        let profile = request.trigger.profile();
        let (input, truncated) = kept_json(kept_input.unwrap_or_else(|| request.input.clone()));
        let new_run = NewRun {
            id: run_id,
            worker_id,
            version: version.version,
            team_id: worker.team_id,
            run_as: user.clone(),
            trigger: request.trigger,
            routine_id: run_as.routine_id(),
            routine_firing: run_as.firing().map(str::to_owned),
            depth: request.depth,
            input,
            truncated,
        };
        let span = tracing::Span::current();
        span.record("run_id", tracing::field::display(new_run.id));
        if let Some(reason) = self
            .refusal(
                &run_as,
                project,
                Some(team),
                &version,
                consent.as_ref(),
                request.depth,
            )
            .await?
        {
            span.record("status", "refused");
            return self
                .unstarted(&new_run, profile, RunStatus::Refused, reason)
                .await;
        }
        match self.runs.admit(&new_run, profile).await.map_err(internal)? {
            Admission::Admitted => {}
            Admission::Refused(_) => {
                span.record("status", "refused");
                return self.stored_run(new_run.id).await;
            }
            Admission::Busy(_) => {
                span.record("status", "busy");
                return self.stored_run(new_run.id).await;
            }
            // A server restart can hand a routine firing out again; its
            // worker already ran (or was refused) once, and runs no more.
            Admission::AlreadyRan => return Err(already_ran()),
        }
        // Nobody is waiting on a schedule or an event, nor on a caller who
        // is not on their own signed-in session (an API key, a token, an
        // agent): the meters are told so.
        let unattended =
            request.trigger.unattended() || matches!(run_as, RunAs::UnattendedCaller(_));
        let verdict = self
            .meter
            .admit(&MeterRequest {
                caller: user.clone(),
                team_id: worker.team_id,
                worker_id,
                run_id: new_run.id,
                profile,
                unattended,
            })
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(error = ?error, "worker meter failed; refusing the run");
                MeterVerdict::Refused(MeterRefusal::Unavailable)
            });
        let charge = match verdict {
            MeterVerdict::Run { charge } => charge,
            MeterVerdict::Refused(refusal) => {
                // An unattended run with no credit is skipped, never queued;
                // a meter that could not answer is a passing refusal, which
                // leaves the routine firing free to be tried again.
                let status = match refusal {
                    MeterRefusal::Unavailable => RunStatus::Busy,
                    MeterRefusal::NoCredit if request.trigger.unattended() => RunStatus::Skipped,
                    MeterRefusal::NoCredit | MeterRefusal::NotLinked => RunStatus::Refused,
                };
                span.record("status", status.as_ref());
                return self
                    .end_unstarted(new_run.id, status, refusal.message())
                    .await;
            }
        };
        if let Some(charge) = charge
            && let Err(error) = self.runs.set_charge(new_run.id, charge).await
        {
            // Without the charge stored, a crash could leave it open.
            tracing::warn!(error = ?error, "could not store a worker run charge");
            self.settle(new_run.id, &user, Some(charge), false).await;
            return self
                .end_unstarted(
                    new_run.id,
                    RunStatus::Busy,
                    MeterRefusal::Unavailable.message(),
                )
                .await;
        }
        let token = match self.tokens.mint(
            &RunClaims {
                run_id: new_run.id,
                worker_id,
                version: version.version,
                team_id: worker.team_id,
                user: user.as_ref().to_owned(),
                unattended,
                program: RunProgram {
                    agent: request.program.agent,
                    routine_id: request.program.routine_id.or(run_as.routine_id()),
                },
            },
            profile.time_limit() + TOKEN_MARGIN,
        ) {
            Ok(token) => token,
            Err(error) => {
                tracing::error!(error = ?error, "could not mint a worker run token");
                self.settle(new_run.id, &user, charge, false).await;
                return self
                    .end_unstarted(
                        new_run.id,
                        RunStatus::Failed,
                        "this could not be started right now; try again shortly",
                    )
                    .await;
            }
        };
        let cancel = CancellationToken::new();
        if let Ok(mut live) = self.live.lock() {
            live.insert(new_run.id, cancel.clone());
        }
        let started_at = std::time::Instant::now();
        let outcome = self
            .runner
            .run(
                Program {
                    run_id: new_run.id,
                    source: version.source,
                    input: request.input,
                    token,
                    time_limit: profile.time_limit(),
                },
                cancel,
            )
            .await;
        if let Ok(mut live) = self.live.lock() {
            live.remove(&new_run.id);
        }
        let duration_ms = i32::try_from(started_at.elapsed().as_millis()).unwrap_or(i32::MAX);
        let (result, result_cut) = match outcome.result {
            Some(value) => {
                let (value, cut) = kept_json(value);
                (Some(value), cut)
            }
            None => (None, false),
        };
        let (error, error_cut) = match outcome.error {
            Some(error) => {
                let (error, cut) = kept_text(&error, MAX_KEPT_BYTES);
                (Some(error), cut)
            }
            None => (None, false),
        };
        let (logs, logs_cut) = kept_text(&outcome.logs, MAX_KEPT_BYTES);
        let finished = Finished {
            status: outcome.status,
            result,
            error,
            logs: (!logs.is_empty()).then_some(logs),
            truncated: result_cut || error_cut || logs_cut,
            started: outcome.started,
            duration_ms,
        };
        span.record("status", finished.status.as_ref());
        self.runs
            .finish(new_run.id, &finished)
            .await
            .map_err(internal)?;
        self.settle(new_run.id, &user, charge, outcome.started)
            .await;
        self.stored_run(new_run.id).await
    }

    #[tracing::instrument(name = "workers.check_routine", skip_all, fields(worker_id = %worker_id), err)]
    async fn check_routine(
        &self,
        worker_id: Uuid,
        owner: &MacroUserIdStr<'static>,
    ) -> Result<(), WorkerError> {
        let worker = self
            .repo
            .get(worker_id)
            .await
            .map_err(internal)?
            .ok_or(WorkerError::NotFound)?
            .worker;
        self.access
            .get_access_level(Some(owner), &worker_id.to_string(), EntityType::Worker)
            .await
            .map_err(access_error)?
            .ok_or(WorkerError::NotFound)?;
        let owner_team = self
            .access
            .get_user_team(owner)
            .await
            .map_err(access_error)?
            .map(|team| team.team_id);
        if worker.team_id.is_none() || !on_team(&worker, owner, owner_team) {
            return Err(WorkerError::OtherTeam);
        }
        if self.repo.is_support_seat(owner).await.map_err(internal)? {
            return Err(WorkerError::SupportSeat);
        }
        Ok(())
    }

    #[tracing::instrument(name = "workers.runs", skip_all, fields(worker_id = %worker_id), err)]
    async fn runs(
        &self,
        worker_id: Uuid,
        viewer: MacroUserIdStr<'static>,
    ) -> Result<Vec<WorkerRun>, WorkerError> {
        let worker = self
            .repo
            .get(worker_id)
            .await
            .map_err(internal)?
            .ok_or(WorkerError::NotFound)?
            .worker;
        self.access
            .get_access_level(Some(&viewer), &worker_id.to_string(), EntityType::Worker)
            .await
            .map_err(access_error)?
            .ok_or(WorkerError::NotFound)?;
        let viewer_team = self
            .access
            .get_user_team(&viewer)
            .await
            .map_err(access_error)?
            .map(|team| team.team_id);
        if !on_team(&worker, &viewer, viewer_team) {
            return Err(WorkerError::OtherTeam);
        }
        let all = self.reads_all_runs(&viewer, worker.team_id).await?;
        self.runs
            .list(worker_id, (!all).then_some(viewer.as_ref()), LIST_LIMIT)
            .await
            .map_err(internal)
    }

    #[tracing::instrument(name = "workers.get_run", skip_all, fields(run_id = %run_id), err)]
    async fn get_run(
        &self,
        run_id: Uuid,
        viewer: MacroUserIdStr<'static>,
    ) -> Result<WorkerRun, WorkerError> {
        let run = self.stored_run(run_id).await?;
        if run.run_as == viewer.as_ref() || self.reads_all_runs(&viewer, run.team_id).await? {
            return Ok(run);
        }
        Err(WorkerError::NotFound)
    }

    #[tracing::instrument(name = "workers.run_read_rows", skip_all, fields(run_id = %run_id, database_id = %request.database_id), err)]
    async fn read_rows(
        &self,
        token: &str,
        run_id: Uuid,
        request: ReadAppRows,
    ) -> Result<AppRows, WorkerError> {
        if request.sql.trim().is_empty() || request.sql.len() > MAX_APP_SQL_BYTES {
            return Err(WorkerError::Invalid(format!(
                "a rows.read statement is 1 to {MAX_APP_SQL_BYTES} bytes"
            )));
        }
        let (claims, _slot) = self.enter_call(token, run_id).await?;
        let call = self.admit_call(claims).await?;
        let tables = call.manifest.read_tables(request.database_id);
        if tables.is_empty() {
            return Err(WorkerError::Undeclared(
                "this worker did not declare that it reads this database".to_owned(),
            ));
        }
        self.on_team(request.database_id, call.team).await?;
        // Workers read the raw shape their code was written for; columnInfo
        // is additive.
        self.data
            .read_rows(&call.user, request.database_id, &tables, &request.sql)
            .await
            .map(|rows| rows.in_shape(false))
            .map_err(data_error)
    }

    #[tracing::instrument(name = "workers.run_add_row", skip_all, fields(run_id = %run_id, database_id = %request.database_id), err)]
    async fn add_row(
        &self,
        token: &str,
        run_id: Uuid,
        request: AddAppRow,
    ) -> Result<AppRowWritten, WorkerError> {
        self.write(
            token,
            run_id,
            request.database_id,
            RowWrite::Add {
                table_id: request.table_id,
                cells: request.cells,
            },
        )
        .await
    }

    #[tracing::instrument(name = "workers.run_update_row", skip_all, fields(run_id = %run_id, database_id = %request.database_id), err)]
    async fn update_row(
        &self,
        token: &str,
        run_id: Uuid,
        request: UpdateAppRow,
    ) -> Result<AppRowWritten, WorkerError> {
        self.write(
            token,
            run_id,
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

    #[tracing::instrument(name = "workers.run_upsert_row", skip_all, fields(run_id = %run_id, database_id = %request.database_id, created), err)]
    async fn upsert_row(
        &self,
        token: &str,
        run_id: Uuid,
        request: UpsertAppRow,
    ) -> Result<AppRowUpserted, WorkerError> {
        if request.cells.is_empty() || request.cells.len() > MAX_APP_CELLS {
            return Err(WorkerError::Invalid(format!(
                "a row write holds 1 to {MAX_APP_CELLS} cells"
            )));
        }
        let key = upsert_key(&request.cells, request.key_column_id)
            .map_err(WorkerError::Invalid)?
            .clone();
        // One call, like any other write, through the run's call gate; the
        // slot is held until the row is written.
        let (claims, _slot) = self.enter_call(token, run_id).await?;
        let call = self.admit_call(claims).await?;
        if !call
            .manifest
            .writes_table(request.database_id, request.table_id)
        {
            return Err(WorkerError::Undeclared(
                "this worker did not declare that it changes this table".to_owned(),
            ));
        }
        self.on_team(request.database_id, call.team).await?;
        let lock = self
            .runs
            .lock_key(request.table_id, &upsert_key_text(&key))
            .await
            .map_err(internal)?;
        let upserted = as_routine(
            call.program.routine_id,
            self.upsert_locked(&call.user, call.program.agent, request, &key),
        )
        .await;
        lock.release().await;
        if let Ok(upserted) = &upserted {
            tracing::Span::current().record("created", upserted.created);
        }
        upserted
    }

    #[tracing::instrument(name = "workers.run_fetch", skip_all, fields(run_id = %run_id, connection_id = %request.connection), err)]
    async fn fetch(
        &self,
        token: &str,
        run_id: Uuid,
        request: FetchRequest,
    ) -> Result<FetchResponse, WorkerError> {
        // Through the run's call gate like every workspace call; the slot is
        // held until the outside call answers.
        let (claims, _slot) = self.enter_call(token, run_id).await?;
        let call = self.admit_call(claims).await?;
        if !call.manifest.calls_connection(request.connection) {
            return Err(WorkerError::Undeclared(
                "this worker did not declare that it calls this connection".to_owned(),
            ));
        }
        // Everything is checked before the meter, so a refused request is
        // never counted as an outside action.
        let prepared = self
            .custom_connections
            .prepare(call.team, request)
            .await
            .map_err(fetch_error)?;
        // A change is a declared operation of the connection (the prepare
        // above refused anything else, and any that reaches people), and one
        // this version declares exactly as the connection lists it now, so a
        // changed operation needs the person's allowing again.
        if let Some(operation) = prepared.operation()
            && !call
                .manifest
                .makes_operation(prepared.connection_id(), operation)
        {
            return Err(WorkerError::Undeclared(
                "this worker did not declare that it makes this change through this connection"
                    .to_owned(),
            ));
        }
        let send_named = ::crm::domain::dnd::outside::looks_like_send(&format!(
            "{} {}",
            prepared.method(),
            prepared.path()
        ));
        if prepared.operation().is_some() || !prepared.method().reads_only() || send_named {
            self.check_fetch_write(&call, &prepared).await?;
        }
        // A change that names a person passed do-not-contact above; it goes
        // out only once that person's account holder approved this exact
        // call, once.
        if prepared.names_people() {
            match self
                .person_writes
                .admit(&person_write(&call, &prepared))
                .await
            {
                PersonWriteVerdict::Send => {}
                PersonWriteVerdict::NotSent(text) => return Err(WorkerError::Refused(text)),
            }
        }
        let gate = self
            .outside
            .admit(&OutsideCall {
                user: call.user.clone(),
                team: call.team,
                run_id,
                tool: format!("custom_connection:{}", prepared.host()),
                unattended: call.unattended,
            })
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(error = ?error, "outside action admission failed; refusing the call");
                OutsideGate::Refuse(
                    "Nothing was sent. Calls to outside apps could not be checked right now; try again shortly."
                        .to_owned(),
                )
            });
        let charge = match gate {
            OutsideGate::Run { charge } => charge,
            OutsideGate::Refuse(text) => return Err(WorkerError::Refused(text)),
        };
        let response = self.custom_connections.send(prepared).await;
        if let Some(charge) = charge {
            self.outside
                .finish(&call.user, charge, response.is_ok())
                .await;
        }
        response.map_err(fetch_error)
    }

    #[tracing::instrument(name = "workers.run_verify_signature", skip_all, fields(run_id = %run_id, connection_id = %request.connection), err)]
    async fn verify_signature(
        &self,
        token: &str,
        run_id: Uuid,
        request: VerifySignature,
    ) -> Result<SignatureVerdict, WorkerError> {
        let (claims, _slot) = self.enter_call(token, run_id).await?;
        let call = self.admit_call(claims).await?;
        if !call.manifest.calls_connection(request.connection) {
            return Err(WorkerError::Undeclared(
                "this worker did not declare that it uses this connection".to_owned(),
            ));
        }
        self.custom_connections
            .verify_signature(call.team, request)
            .await
            .map_err(fetch_error)
    }

    #[tracing::instrument(
        name = "workers.run_connection_call",
        skip_all,
        fields(run_id = %run_id, app = %request.app, action = %request.action, outcome),
        err
    )]
    async fn call_connection(
        &self,
        token: &str,
        run_id: Uuid,
        request: ConnectionCall,
    ) -> Result<ConnectionAnswer, WorkerError> {
        let ConnectionCall {
            app,
            action,
            arguments,
        } = request;
        if app.is_empty()
            || app.len() > MAX_SLUG_BYTES
            || action.is_empty()
            || action.len() > MAX_SLUG_BYTES
        {
            return Err(WorkerError::Invalid(format!(
                "a connected-app call names an app and an action of 1 to {MAX_SLUG_BYTES} bytes"
            )));
        }
        let arguments = match arguments {
            Value::Null => Value::Object(serde_json::Map::new()),
            Value::Object(_) => arguments,
            _ => {
                return Err(WorkerError::Invalid(
                    "a connected-app call's arguments are an object".to_owned(),
                ));
            }
        };
        if arguments.to_string().len() > MAX_CONNECTION_ARGUMENT_BYTES {
            return Err(WorkerError::Invalid(format!(
                "a connected-app call's arguments are at most {MAX_CONNECTION_ARGUMENT_BYTES} bytes"
            )));
        }
        // The same per-run gate and call count as the row calls: the slot is
        // held until the provider answers.
        let (claims, _slot) = self.enter_call(token, run_id).await?;
        let call = self.admit_call(claims).await?;
        if !call.manifest.allows_connection(&app, &action) {
            return Err(WorkerError::Undeclared(format!(
                "this worker did not declare that it runs {action} on {app}"
            )));
        }
        // Also refused on save; checked here so adding a held word applies
        // to versions already saved.
        if held_worker_action(&action) {
            return Err(WorkerError::Refused(format!(
                "Nothing was sent. {action} is not available to apps that run on their own yet."
            )));
        }
        // Owner only for now: a run uses the running person's own
        // connection, so only the worker's owner's runs may call out. A
        // teammate running a team worker never reaches the owner's account,
        // and a connection shared with someone is never used by a worker.
        let worker = self
            .repo
            .get(call.worker_id)
            .await
            .map_err(internal)?
            .ok_or(WorkerError::Forbidden)?
            .worker;
        if worker.user_id.as_ref() != call.user.as_ref() {
            return Err(WorkerError::Refused(
                "Nothing was sent. Only the worker's owner's runs can use connected apps."
                    .to_owned(),
            ));
        }
        let tool = format!("{app}:{action}");
        // Messages to people pass the same do-not-contact check as an
        // agent's; a refused one never takes a slot. An Outlook reply names
        // nobody, which the gate holds as unreadable: its person is read
        // from the original and checked there instead.
        if !matches!(
            super::unsubscribe::classify(&app, &action, &arguments),
            super::unsubscribe::EmailSend::Reply { .. }
        ) {
            self.connections
                .check_send(&call.user, &tool, &arguments)
                .await
                .map_err(WorkerError::Refused)?;
        }
        // An email goes to one known person and carries their link, or is
        // not sent; nothing here takes a slot.
        let email_to = self
            .email_recipient(&call.user, &tool, &app, &action, &arguments)
            .await
            .map_err(WorkerError::Refused)?;
        let read_only = self.connections.read_only(&app, &action).await == Some(true);
        let slot = self
            .runs
            .take_connection_call(
                &NewConnectionCall {
                    run_id,
                    worker_id: call.worker_id,
                    run_as: call.user.as_ref().to_owned(),
                    app: app.clone(),
                    action: action.clone(),
                    read_only,
                    send: ::crm::domain::dnd::outside::looks_like_send(&tool),
                },
                call.profile.max_connection_calls(),
            )
            .await
            .map_err(internal)?;
        let ConnectionSlot::Taken(slot) = slot else {
            tracing::Span::current().record("outcome", "limit");
            return Err(slot_refusal(slot));
        };
        let gate = match self
            .connections
            .admit(&call.user, &tool, call.unattended)
            .await
        {
            Ok(gate) => gate,
            Err(error) => {
                tracing::warn!(error = ?error, "outside-action meter unavailable; refusing the call");
                ConnectionGate::Refuse(METER_PAUSED.to_owned())
            }
        };
        let charge = match gate {
            ConnectionGate::Run { charge } => charge,
            ConnectionGate::Refuse(text) => {
                self.end_connection_call(slot, ConnectionOutcome::Refused)
                    .await;
                tracing::Span::current().record("outcome", "refused");
                return Err(WorkerError::Refused(text));
            }
        };
        // A send to one person carries their unsubscribe link; when it
        // cannot be made, nothing is sent.
        let arguments = match self
            .footed(call.team, &app, &action, arguments, email_to.as_deref())
            .await
        {
            Ok(arguments) => arguments,
            Err(text) => {
                if let Some(charge) = charge {
                    self.connections.finish(&call.user, charge, false).await;
                }
                self.end_connection_call(slot, ConnectionOutcome::Refused)
                    .await;
                tracing::Span::current().record("outcome", "refused");
                return Err(WorkerError::Refused(text));
            }
        };
        let answer = self
            .connections
            .execute(&call.user, &app, &action, &arguments)
            .await;
        let succeeded = matches!(&answer, Ok(answer) if answer.successful);
        if let Some(charge) = charge {
            self.connections.finish(&call.user, charge, succeeded).await;
        }
        let outcome = match &answer {
            Ok(_) => ConnectionOutcome::Ok,
            Err(_) => ConnectionOutcome::Error,
        };
        self.end_connection_call(slot, outcome).await;
        tracing::Span::current().record("outcome", outcome.as_ref());
        answer.map_err(|failure| match failure {
            ConnectionFailure::NotConnected(_)
            | ConnectionFailure::Unavailable
            | ConnectionFailure::Provider(_) => WorkerError::Refused(failure.to_string()),
        })
    }

    #[tracing::instrument(name = "workers.run_upsert_contact", skip_all, fields(run_id = %run_id, outcome), err)]
    async fn upsert_contact(
        &self,
        token: &str,
        run_id: Uuid,
        request: UpsertContact,
    ) -> Result<ContactUpserted, WorkerError> {
        let upserted = self.crm_upsert_contact(token, run_id, request).await?;
        tracing::Span::current().record("outcome", upserted.outcome.as_ref());
        Ok(upserted)
    }

    #[tracing::instrument(name = "workers.run_upsert_entry", skip_all, fields(run_id = %run_id, pipeline_id = %request.pipeline_id, outcome), err)]
    async fn upsert_entry(
        &self,
        token: &str,
        run_id: Uuid,
        request: UpsertEntry,
    ) -> Result<EntryUpserted, WorkerError> {
        let upserted = self.crm_upsert_entry(token, run_id, request).await?;
        tracing::Span::current().record("outcome", upserted.outcome.as_ref());
        Ok(upserted)
    }

    #[tracing::instrument(
        name = "workers.sweep",
        skip_all,
        fields(abandoned, settled, purged),
        err
    )]
    async fn sweep(&self) -> Result<(), WorkerError> {
        let now = Utc::now();
        let abandoned = self
            .runs
            .end_abandoned(now - ABANDONED_AFTER)
            .await
            .map_err(internal)?;
        let unsettled = self.runs.unsettled().await.map_err(internal)?;
        let mut settled = 0_usize;
        for run in unsettled {
            let Ok(caller) = MacroUserIdStr::try_from(run.run_as) else {
                continue;
            };
            if self
                .meter
                .finish(&caller, run.charge, run.started)
                .await
                .is_ok()
                && self.runs.mark_metered(run.id).await.is_ok()
            {
                settled += 1;
            }
        }
        let purged = self.runs.purge(now - RETENTION).await.map_err(internal)?;
        let span = tracing::Span::current();
        span.record("abandoned", abandoned.len());
        span.record("settled", settled);
        span.record("purged", purged);
        Ok(())
    }
}
