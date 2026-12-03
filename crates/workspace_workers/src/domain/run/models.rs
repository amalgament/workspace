//! A worker run, how it was asked for, and the limits it runs under.

use std::time::Duration;

use bot_id::BotId;
use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// Most bytes kept of a run's input, result, error and logs each.
pub const MAX_KEPT_BYTES: usize = 64 * 1024;
/// How long a run's input, result, error and logs are kept.
pub const RETENTION: chrono::TimeDelta = chrono::TimeDelta::days(30);
/// Runs of one team at once.
pub const TEAM_RUNNING: i64 = 2;
/// Runs of one team per hour.
pub const TEAM_RUNS_PER_HOUR: i64 = 120;
/// Minutes of run time per team per UTC day.
pub const TEAM_MINUTES_PER_DAY: i64 = 600;
/// Runs of one worker per hour.
pub const WORKER_RUNS_PER_HOUR: i64 = 60;
/// Deepest chain of runs started by a worker's own writes.
pub const MAX_DEPTH: u8 = 1;
/// Workspace calls one run may have in flight at once. Calls past it wait
/// their turn (bounded by the run's time limit), so a program that fires
/// all of its calls at once holds at most this many host database
/// connections. Four keeps a run's fan-out well under the team's share of
/// the host pool while still overlapping a program's independent reads.
pub const MAX_CALLS_IN_FLIGHT: usize = 4;
/// How long a run token outlives its run's time limit.
pub const TOKEN_MARGIN: Duration = Duration::from_secs(30);
/// Connected-app calls of one worker per UTC day, across all its runs.
/// The same starting value as a shared connection's daily limit (review,
/// 2026-11-13); tune from real use.
pub const WORKER_CONNECTION_CALLS_PER_DAY: i32 = 1_000;
/// Of those, calls to actions the provider does not mark read-only, other
/// than sends.
pub const WORKER_CONNECTION_WRITES_PER_DAY: i32 = 100;
/// Sends (an email or message to someone) of one worker per UTC day, until
/// its owner sets another limit (`worker_entities.daily_send_limit`).
pub const WORKER_SENDS_PER_DAY_DEFAULT: i32 = 100;
/// The most sends per UTC day an owner may allow one worker.
pub const WORKER_SENDS_PER_DAY_CEILING: i32 = 500;
/// CRM writes (contacts and pipeline entries) of one worker per UTC day,
/// across all its runs.
pub const WORKER_CRM_WRITES_PER_DAY: i32 = 2_000;
/// Largest arguments object of one connected-app call, in bytes.
pub const MAX_CONNECTION_ARGUMENT_BYTES: usize = 64 * 1024;

/// How long a run may take and how much it may call.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::AsRefStr, strum::EnumString,
)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum RunProfile {
    /// Someone is waiting: 30 seconds, 200 workspace calls.
    Interactive,
    /// Schedules and events: 5 minutes, 2,000 workspace calls.
    Long,
}

impl RunProfile {
    /// The run's time limit.
    pub fn time_limit(self) -> Duration {
        match self {
            Self::Interactive => Duration::from_secs(30),
            Self::Long => Duration::from_secs(300),
        }
    }

    /// Workspace calls one run may make.
    pub fn max_calls(self) -> i32 {
        match self {
            Self::Interactive => 200,
            Self::Long => 2_000,
        }
    }

    /// CRM writes one run may make (they also count as workspace calls):
    /// each `worker.crm.upsertContact` and `worker.pipeline.upsertEntry`,
    /// whatever it decides.
    pub fn max_crm_writes(self) -> i32 {
        match self {
            Self::Interactive => 50,
            Self::Long => 500,
        }
    }

    /// Connected-app calls one run may make (they also count as workspace
    /// calls).
    pub fn max_connection_calls(self) -> i32 {
        match self {
            Self::Interactive => 20,
            Self::Long => 200,
        }
    }
}

/// What started a run.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::AsRefStr, strum::EnumString,
)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum RunTrigger {
    /// A person pressed Run.
    Manual,
    /// A routine's schedule.
    Schedule,
    /// A routine's event.
    Event,
    /// An app frame.
    App,
    /// The public MCP.
    Mcp,
    /// The worker's inbound webhook.
    Webhook,
}

impl RunTrigger {
    /// The profile a trigger runs under.
    pub fn profile(self) -> RunProfile {
        match self {
            Self::Manual | Self::App | Self::Mcp => RunProfile::Interactive,
            // A webhook answers its sender at once and runs in the
            // background, so it gets the unattended profile too.
            Self::Schedule | Self::Event | Self::Webhook => RunProfile::Long,
        }
    }

    /// Whether nobody is waiting on the run.
    pub fn unattended(self) -> bool {
        self.profile() == RunProfile::Long
    }
}

/// Whose rights a run uses. Kept a parameter so the owner decision can
/// change without touching the run path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunAs {
    /// The person asking from their own signed-in session, who must be on
    /// the worker's team and have allowed the current version's manifest.
    Caller(MacroUserIdStr<'static>),
    /// A credential acting for a person who is not at the keyboard (an API
    /// key, an SDK or MCP token, an agent, an internal service): the person
    /// must be on the worker's team and have approved this exact version to
    /// run on its own, as for a routine.
    UnattendedCaller(MacroUserIdStr<'static>),
    /// A routine's owner, only on a version they approved to run unattended.
    RoutineOwner {
        /// The routine's owner.
        owner: MacroUserIdStr<'static>,
        /// The routine.
        routine_id: Uuid,
        /// The firing this run answers (a schedule slot or an event); a
        /// firing runs a worker at most once.
        firing: String,
    },
    /// The person who turned on the worker's inbound webhook, only on a
    /// version they approved to run unattended, exactly as a routine's
    /// owner.
    WebhookOwner {
        /// Who turned the webhook on.
        owner: MacroUserIdStr<'static>,
        /// The webhook.
        webhook_id: Uuid,
    },
}

impl RunAs {
    /// The person whose rights are used.
    pub fn user(&self) -> &MacroUserIdStr<'static> {
        match self {
            Self::Caller(user)
            | Self::UnattendedCaller(user)
            | Self::RoutineOwner { owner: user, .. }
            | Self::WebhookOwner { owner: user, .. } => user,
        }
    }

    /// The person a run acts for with nobody of theirs asking: a routine's
    /// or a webhook's owner. Such a run needs their unattended approval of
    /// the exact version, and never runs as a support seat; a refusal is
    /// stored as a run. ([`Self::UnattendedCaller`] is checked the same way
    /// but answered as an error, since its caller is waiting.)
    pub fn unattended_owner(&self) -> Option<&MacroUserIdStr<'static>> {
        match self {
            Self::Caller(_) | Self::UnattendedCaller(_) => None,
            Self::RoutineOwner { owner, .. } | Self::WebhookOwner { owner, .. } => Some(owner),
        }
    }

    /// The routine, for a routine run.
    pub fn routine_id(&self) -> Option<Uuid> {
        match self {
            Self::Caller(_) | Self::UnattendedCaller(_) | Self::WebhookOwner { .. } => None,
            Self::RoutineOwner { routine_id, .. } => Some(*routine_id),
        }
    }

    /// The routine firing, for a routine run.
    pub fn firing(&self) -> Option<&str> {
        match self {
            Self::Caller(_) | Self::UnattendedCaller(_) | Self::WebhookOwner { .. } => None,
            Self::RoutineOwner { firing, .. } => Some(firing),
        }
    }
}

/// A request to run a worker's current version.
#[derive(Debug, Clone, PartialEq)]
pub struct StartRun {
    /// Passed to `main` as `input`.
    pub input: Value,
    /// The program that asked for the run, if one did.
    pub program: RunProgram,
    /// What started it.
    pub trigger: RunTrigger,
    /// How many worker runs led to this one through their own writes.
    pub depth: u8,
    /// Run exactly this version, the one the caller checked; refused when it
    /// is no longer current, so an edit landing in between never runs in
    /// its place. `None` runs the current version.
    pub version: Option<i32>,
}

/// How a run ended, or why it never ran.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::AsRefStr, strum::EnumString,
)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum RunStatus {
    /// Still running.
    Running,
    /// `main` returned.
    Succeeded,
    /// `main` threw, or the runner failed.
    Failed,
    /// It reached its time limit.
    TimedOut,
    /// It was stopped, by the team switch or shutdown.
    Cancelled,
    /// A limit, the meter or a check refused it before it started.
    Refused,
    /// An unattended run that was not started (no credit).
    Skipped,
    /// Not started for a passing reason (the team is running as many
    /// workers as it can, or the platform could not answer); a routine tries
    /// it again.
    Busy,
}

impl RunStatus {
    /// Whether the run is over.
    pub fn is_terminal(self) -> bool {
        self != Self::Running
    }
}

/// A run as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WorkerRun {
    /// The run.
    pub id: Uuid,
    /// The worker.
    pub worker_id: Uuid,
    /// The version that ran.
    pub version: i32,
    /// The worker's team when the run was asked for.
    pub team_id: Option<Uuid>,
    /// The person whose rights it used.
    pub run_as: String,
    /// What started it.
    pub trigger: RunTrigger,
    /// The routine, for a routine run.
    pub routine_id: Option<Uuid>,
    /// Its limits.
    pub profile: RunProfile,
    /// How it ended.
    pub status: RunStatus,
    /// Its input, truncated; gone after the retention period.
    #[cfg_attr(feature = "inbound", schema(value_type = Option<Object>))]
    pub input: Option<Value>,
    /// What `main` returned, truncated; gone after the retention period.
    #[cfg_attr(feature = "inbound", schema(value_type = Option<Object>))]
    pub result: Option<Value>,
    /// Why it failed or was refused, safe to show.
    pub error: Option<String>,
    /// What it logged, truncated.
    pub logs: Option<String>,
    /// Whether anything above was cut.
    pub truncated: bool,
    /// Workspace calls it made.
    pub api_calls: i32,
    /// When it was asked for.
    pub created_at: DateTime<Utc>,
    /// When it ended.
    pub finished_at: Option<DateTime<Utc>>,
    /// How long it ran.
    pub duration_ms: Option<i32>,
}

/// A run about to be admitted.
#[derive(Debug, Clone, PartialEq)]
pub struct NewRun {
    /// The run's id.
    pub id: Uuid,
    /// The worker.
    pub worker_id: Uuid,
    /// The version to run.
    pub version: i32,
    /// The worker's team.
    pub team_id: Option<Uuid>,
    /// Whose rights it uses.
    pub run_as: MacroUserIdStr<'static>,
    /// What started it.
    pub trigger: RunTrigger,
    /// The routine, for a routine run.
    pub routine_id: Option<Uuid>,
    /// The routine firing it answers.
    pub routine_firing: Option<String>,
    /// How many runs led to it.
    pub depth: u8,
    /// Its input, truncated.
    pub input: Value,
    /// Whether the input was cut.
    pub truncated: bool,
}

/// What the run-start limits decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    /// Stored as running; the code may start.
    Admitted,
    /// Stored as refused with this reason.
    Refused(String),
    /// Stored as busy (the team runs as many workers as it can) with this
    /// reason.
    Busy(String),
    /// The routine firing already has a run; nothing was stored.
    AlreadyRan,
}

/// How a run ended, as the runner reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct Finished {
    /// The status.
    pub status: RunStatus,
    /// What `main` returned, truncated.
    pub result: Option<Value>,
    /// Why it failed.
    pub error: Option<String>,
    /// What it logged, truncated.
    pub logs: Option<String>,
    /// Whether the result, error or logs were cut.
    pub truncated: bool,
    /// Whether the sandbox started.
    pub started: bool,
    /// How long it ran.
    pub duration_ms: i32,
}

/// What a run token says; checked against the stored run on every call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunClaims {
    /// The run.
    pub run_id: Uuid,
    /// The worker.
    pub worker_id: Uuid,
    /// The version running.
    pub version: i32,
    /// The worker's team.
    pub team_id: Option<Uuid>,
    /// The person whose rights it uses.
    pub user: String,
    /// Nobody is waiting on the run: a schedule or an event, or a caller
    /// not on their own signed-in session. What the meters are told.
    pub unattended: bool,
    /// The program whose run this is, which its row writes carry.
    #[serde(default)]
    pub program: RunProgram,
}

/// The program a worker run acts for, when one asked for it rather than a
/// person, an inbound address or a schedule. Its row writes carry it, as
/// that program's own writes do, so the databases events they publish
/// never start a `database.row_added` or `database.row_changed` routine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunProgram {
    /// The agent that asked (the RunWorker tool, or an agent's SDK code):
    /// its writes are made as that agent acting for the person.
    pub agent: Option<BotId>,
    /// The routine whose run asked (a routine's worker step, or its code
    /// calling the run route): its writes carry the routine's id.
    pub routine_id: Option<Uuid>,
}

/// The run behind a worker route call, once every check passed.
#[derive(Debug, Clone, PartialEq)]
pub struct AdmittedCall {
    /// The person whose rights the call uses.
    pub user: MacroUserIdStr<'static>,
    /// The worker's team, whose databases alone the call may reach.
    pub team: Uuid,
    /// What the running version may reach.
    pub manifest: super::super::models::WorkerManifest,
    /// The worker.
    pub worker_id: Uuid,
    /// The run's limits.
    pub profile: RunProfile,
    /// Whether nobody is waiting on the run (from its token).
    pub unattended: bool,
    /// The program the run acts for, if one asked for it (from its token).
    pub program: RunProgram,
}

/// One outside call a run asks to make, as the outside-action meter sees
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideCall {
    /// The person whose rights the run uses.
    pub user: MacroUserIdStr<'static>,
    /// The worker's team.
    pub team: Uuid,
    /// The run, for the per-run limit.
    pub run_id: Uuid,
    /// What is called, as `custom_connection:<host>`.
    pub tool: String,
    /// Whether no person is behind the run.
    pub unattended: bool,
}

/// The outside-action meter's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutsideGate {
    /// Make the call; settle `charge` after, when there is one.
    Run {
        /// The charge to settle.
        charge: Option<Uuid>,
    },
    /// Do not make it; the text is safe to show.
    Refuse(String),
}

/// Why the meter refused a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeterRefusal {
    /// The organization has no prepaid credit.
    NoCredit,
    /// The person is not linked to a paying organization.
    NotLinked,
    /// The meter could not answer; refusing is the safe side.
    Unavailable,
}

impl MeterRefusal {
    /// The plain text a person sees.
    pub fn message(&self) -> &'static str {
        match self {
            Self::NoCredit => "your workspace has no credit left, so this did not run",
            Self::NotLinked => "this account cannot run workers yet",
            Self::Unavailable => "this could not be started right now; try again shortly",
        }
    }
}

/// The meter's answer to a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeterVerdict {
    /// Run it, charging this (none while worker pricing is off).
    Run {
        /// The charge to settle at the end.
        charge: Option<Uuid>,
    },
    /// Do not run it.
    Refused(MeterRefusal),
}

/// What the meter is asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeterRequest {
    /// Whose rights the run uses.
    pub caller: MacroUserIdStr<'static>,
    /// The worker's team, which pays.
    pub team_id: Option<Uuid>,
    /// The worker.
    pub worker_id: Uuid,
    /// The run.
    pub run_id: Uuid,
    /// Its limits.
    pub profile: RunProfile,
    /// Whether nobody is waiting on it.
    pub unattended: bool,
}

/// One program run as the runner reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct ProgramRun {
    /// Whether the sandbox process started.
    pub started: bool,
    /// How it ended.
    pub status: RunStatus,
    /// What `main` returned.
    pub result: Option<Value>,
    /// Why it failed.
    pub error: Option<String>,
    /// What it logged, in order.
    pub logs: String,
}

/// One connected-app call a running program asks for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ConnectionCall {
    /// The connected app's slug, as the manifest declares it.
    pub app: String,
    /// The provider action (tool slug), as the manifest declares it.
    pub action: String,
    /// The action's arguments.
    #[serde(default)]
    #[cfg_attr(feature = "inbound", schema(value_type = Object))]
    pub arguments: Value,
}

/// What a connected app's action answered. An action that ran and failed
/// is an answer with `successful` false, not an error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ConnectionAnswer {
    /// Whether the action reports success.
    pub successful: bool,
    /// What it returned.
    #[cfg_attr(feature = "inbound", schema(value_type = Object))]
    pub data: Value,
    /// Its error message, when it failed.
    pub error: Option<String>,
}

/// A connected-app call the limits let through, or the limit that stopped
/// it. Taken under the run's row lock, so two calls never both take the
/// last slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionSlot {
    /// Recorded as pending under this id.
    Taken(Uuid),
    /// The run is no longer running.
    NotRunning,
    /// The run used its connected-app calls.
    RunLimit,
    /// The worker used today's connected-app calls, or today's calls to
    /// actions that may make changes.
    DayLimit,
    /// The worker used today's sends.
    SendLimit,
}

/// Whether a CRM write may go ahead, or the limit that stopped it. Taken
/// under the run's row lock, so two writes never both take the last slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrmSlot {
    /// Counted; write.
    Taken,
    /// The run is no longer running.
    NotRunning,
    /// The run used its CRM writes.
    RunLimit,
    /// The worker used today's CRM writes.
    DayLimit,
}

/// How a recorded connected-app call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::AsRefStr)]
#[strum(serialize_all = "snake_case")]
pub enum ConnectionOutcome {
    /// The action answered (successfully or not).
    Ok,
    /// The provider failed or refused; nothing may have happened.
    Error,
    /// The outside-action meter refused it; it was not sent.
    Refused,
}

/// A connected-app call about to take a slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewConnectionCall {
    /// The run.
    pub run_id: Uuid,
    /// The worker.
    pub worker_id: Uuid,
    /// Whose connection it uses.
    pub run_as: String,
    /// The app.
    pub app: String,
    /// The action.
    pub action: String,
    /// Whether the provider marks the action read-only; unknown is false.
    pub read_only: bool,
    /// Whether the action sends something to someone: counted against the
    /// worker's daily send limit instead of its writes.
    pub send: bool,
}

/// The outside-action meter's answer to one connected-app call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionGate {
    /// Send it; settle `charge` afterwards when there is one.
    Run {
        /// The meter's charge, opaque here.
        charge: Option<String>,
    },
    /// Do not send it; the text is safe to show.
    Refuse(String),
}

/// Why a connected-app call could not be sent or answered.
#[derive(Debug, thiserror::Error)]
pub enum ConnectionFailure {
    /// The person has no live connection to the app.
    #[error("connect {0} in the workspace first; this worker uses your own connection to it")]
    NotConnected(String),
    /// The host has no connections provider.
    #[error("connected apps are not available on this server")]
    Unavailable,
    /// The provider failed or refused; the text is safe to show.
    #[error("{0}")]
    Provider(String),
}
