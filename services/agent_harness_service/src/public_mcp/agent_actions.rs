//! Agent actions over the public MCP server, charged to the workspace's
//! platform credits (owner decision
//! 2026-11-06). Reads and imports are free (imports: owner decision
//! 2026-11-10); writes and bulk changes past the workspace's free daily
//! allowance are charged; code runs and jobs are off
//! for connected agents, except starting and driving agent sessions (owner
//! decision 2026-11-19): those cost no write here, since the session's
//! sandbox time and model calls are charged to its owner, the caller, through
//! the prepaid session path; the caller's AI credit is checked before one
//! starts. The caller's own routines work the same way (owner decision
//! 2026-11-19): no write here, each run billed to its owner as
//! Automation work; deleting one is sent to the workspace to confirm. Rate
//! limits per person ship with it. Everything here is off unless
//! its setting is on.

#[cfg(test)]
mod test;

use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use agent_egress::domain::approval::{MACRO_READS, MACRO_SERVER_SLUG, deletes};
use ai_billing::{AiAdmissionError, AiAdmissionService, AiFeature, DenyReason};
use authentication_service_client::{
    AuthServiceClient,
    amalgament_agent_actions::{AgentActionAdmission, AgentActionUnits},
    amalgament_credits::PlatformCreditDenial,
};
use macro_user_id::user_id::MacroUserIdStr;
use scheduled_action::domain::models::SUPPORT_SEAT_ROUTINE_REFUSAL;
use uuid::Uuid;

/// How a tool is charged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionClass {
    /// Free, rate-limited only.
    Read,
    /// One write unit.
    Write,
    /// One bulk unit per 10 records in the call's largest list, at least 1.
    Bulk,
    /// Moving data in: free however it is started (owner decision
    /// 2026-11-10: "make imports free however they happen"), and
    /// rate-limited only.
    Import,
    /// Managing the caller's own connections where nothing is read or
    /// written in the workspace (disconnecting an app, ending a share of a
    /// custom MCP server): never charged, so taking access away never costs
    /// credits. Rate-limited only.
    Connection,
    /// Starting or driving an agent session (owner decision 2026-11-19):
    /// never charged as a write, because the session's sandbox time
    /// and model calls are charged to its owner on their own. The caller's
    /// AI credit is checked before it runs, so a person out of credit is
    /// refused before a session starts. Rate-limited too.
    AgentSession,
    /// Running a connected app's action (`ReadConnection`, `CallConnection`, owner decision
    /// 2026-11-19): never charged as a write, because the outside-action
    /// meter charges the call to the caller where it runs
    /// (`public_mcp::connections`), and that meter is its credit check: a
    /// caller out of credit is refused there before anything is sent.
    /// Rate-limited here like every call.
    ConnectedApp,
    /// Creating, changing or running the caller's own routine (owner
    /// decision 2026-11-19): like [`ActionClass::AgentSession`], no
    /// write unit, since each run is admitted and billed to the routine's
    /// owner, the caller, as Automation work when it runs. Creating and
    /// running take the caller's Automation credit check first; changing
    /// (pausing included) never does. Rate-limited too.
    Routine,
    /// Deletes, which always ask the owner first (owner decision 2026-11-19),
    /// by the same rule the in-app approval gate uses
    /// ([`agent_egress::domain::approval::deletes`]). Over MCP there is no
    /// approval card yet, so they are refused with a pointer to the
    /// workspace, even with metering off. A deleting `QueryDatabase` is
    /// caught by its SQL in [`AgentActions::admit`].
    ConfirmInWorkspace,
    /// Code runs and jobs: not available to connected agents.
    Blocked,
}

/// Tools that run code or start long jobs.
///
/// Not here: the [`AGENT_SESSIONS`] and [`ROUTINES`] tools (owner decisions
/// 2026-11-19).
const BLOCKED: &[&str] = &[
    "BashCodeExecution",
    "TextEditorCodeExecution",
    "ExecuteCode",
    // Run a model whose own tool calls are not admitted here, now or later.
    "Subagent",
    // Rewrites instructions that routines and triggers run later.
    "ConfigureAgent",
    // Their model calls skip the AI credit check on the tool path (admission
    // wraps only their HTTP routes), so a connected agent cannot use them
    // until that path is admitted.
    "GenerateImage",
    "GenerateObject",
];

/// The [`BLOCKED`] tools the workspace's own AI keeps: exactly those the
/// in-process engine offers in chat (`ai_tools::tools_for(AiHost::AgentSession)`),
/// so moving chat to direct tools takes none away (owner decision
/// 2026-11-25). They run as they do in process: the egress applies the same
/// approvals, and nothing here charges them; their own AI usage is recorded
/// by the tools as in process. A test pins this list to the in-process set.
/// Connected agents and API keys keep the whole block list.
const IN_APP_UNBLOCKED: &[&str] = &[
    "BashCodeExecution",
    "TextEditorCodeExecution",
    "ConfigureAgent",
    "GenerateImage",
    "GenerateObject",
];

/// Every import tool, by exact name, including the import flow's own
/// bookkeeping (staging, declining and finalizing an item). A new import tool
/// is charged as a write until it is added here; a test checks that every
/// tool the import toolsets register is listed.
const IMPORTS: &[&str] = &[
    "CreateImportEntity",
    "DeleteImportEntity",
    "FinalizeImport",
    "ImportCompaniesCsv",
    "ImportFromCrm",
    "ImportFromJira",
    "ImportFromLinear",
    "ImportFromNotion",
    "ImportNotionPage",
    "ImportPipelineCsv",
    "ImportWithMapping",
];

/// Tools that start or drive an agent session, by exact name. The session
/// they start or prompt is owned by and billed to its owner, so its sandbox
/// time (agent37 billing) and model calls (the egress model proxy) are that
/// person's prepaid usage, and its approvals stay the owner's.
const AGENT_SESSIONS: &[&str] = &[
    "DispatchCodingAgent",
    "CreateAgentSession",
    "ManageAgentSession",
];

/// Tools that run a connected app's action, by exact name.
const CONNECTED_APPS: &[&str] = &[
    super::connections::READ_CONNECTION,
    super::connections::CALL_CONNECTION,
];
/// The caller's own routines, by exact name. The routine service keeps each
/// one the caller's and refuses a support seat as owner, as in the app.
const ROUTINES: &[&str] = &["CreateRoutine", "UpdateRoutine", "RunRoutine"];

/// Tools that only take access to the caller's own connections away, by
/// exact name: disconnecting an app, and ending a share of a custom MCP
/// server. `ShareMcpServer` hands access out, so it is not here and is
/// charged as a write.
const CONNECTIONS: &[&str] = &["DisconnectConnection", "UnshareMcpServer"];

/// Tools that change many records in one call.
const BULK: &[&str] = &["BulkSetEntityPropertyOptions", "UpdatePipelineEntries"];

/// Classify a tool by name. Anything not known to be a read is charged as a
/// write, so a new tool is never free by accident.
pub fn classify(tool: &str) -> ActionClass {
    if BLOCKED.contains(&tool) {
        ActionClass::Blocked
    } else if deletes(MACRO_SERVER_SLUG, tool, &serde_json::Value::Null) {
        ActionClass::ConfirmInWorkspace
    } else if MACRO_READS.contains(&tool) {
        ActionClass::Read
    } else if BULK.contains(&tool) {
        ActionClass::Bulk
    } else if IMPORTS.contains(&tool) {
        ActionClass::Import
    } else if CONNECTIONS.contains(&tool) {
        ActionClass::Connection
    } else if AGENT_SESSIONS.contains(&tool) {
        ActionClass::AgentSession
    } else if CONNECTED_APPS.contains(&tool) {
        ActionClass::ConnectedApp
    } else if ROUTINES.contains(&tool) {
        ActionClass::Routine
    } else {
        ActionClass::Write
    }
}

/// Whether an agent-session call runs the agent (starts a session or sends
/// it a prompt), and so takes the caller's AI credit check. Stopping,
/// renaming, archiving or deleting a session never does, so it always works,
/// even with no credit. Arguments that do not read as a known
/// `ManageAgentSession` action take the check: it fails closed.
fn runs_the_agent(tool: &str, arguments: &serde_json::Value) -> bool {
    use agent_session::domain::tool_actions::SessionAction;
    if tool != "ManageAgentSession" {
        return true;
    }
    let Some(action) = arguments.get("action") else {
        return true;
    };
    match serde_json::from_value::<SessionAction>(action.clone()) {
        Ok(SessionAction::Prompt { .. }) | Err(_) => true,
        Ok(
            SessionAction::Rename { .. }
            | SessionAction::Archive { .. }
            | SessionAction::Delete
            | SessionAction::Stop,
        ) => false,
    }
}

/// The longest list anywhere in the arguments, a few levels deep.
fn largest_list(value: &serde_json::Value, depth: u8) -> usize {
    if depth == 0 {
        return 0;
    }
    match value {
        serde_json::Value::Array(items) => items
            .iter()
            .map(|item| largest_list(item, depth - 1))
            .max()
            .unwrap_or(0)
            .max(items.len()),
        serde_json::Value::Object(fields) => fields
            .values()
            .map(|field| largest_list(field, depth - 1))
            .max()
            .unwrap_or(0),
        _ => 0,
    }
}

/// The units one call of `class` asks for.
pub fn units(class: ActionClass, arguments: &serde_json::Value) -> AgentActionUnits {
    match class {
        ActionClass::Read
        | ActionClass::Import
        | ActionClass::Connection
        | ActionClass::AgentSession
        | ActionClass::ConnectedApp
        | ActionClass::Routine
        | ActionClass::ConfirmInWorkspace
        | ActionClass::Blocked => AgentActionUnits::default(),
        ActionClass::Write => AgentActionUnits {
            writes: 1,
            ..Default::default()
        },
        ActionClass::Bulk => AgentActionUnits {
            bulk_units: (largest_list(arguments, 4).div_ceil(10)).max(1) as i64,
            ..Default::default()
        },
    }
}

/// Said after every refusal a retry cannot change, so an agent stops and tells
/// the person instead of calling again (a refused write once drew 11 retries
/// in 7 minutes from a coder that read "sign in again" as a passing fault).
pub const DO_NOT_RETRY: &str = "This is a refusal, not a passing error: calling again, \
    the same way or another way, gets the same answer. Stop, and tell the person \
    exactly what it says.";

/// The text the caller sees for a refusal: the refusal itself, plus
/// [`DO_NOT_RETRY`] unless it is one a later retry can pass (a rate limit or a
/// short pause).
pub fn shown_refusal(text: &'static str) -> String {
    if text == RATE_LIMITED || text == PAUSED {
        text.to_owned()
    } else {
        format!("{text} {DO_NOT_RETRY}")
    }
}

/// The text a refused call returns, for the agent to show the person.
pub const NO_CREDIT: &str = "This workspace is out of credits for agent actions. An owner can add credits at https://account.amalgament.com/billing. Reading and searching still work.";
pub const LIMIT_REACHED: &str = "This workspace has reached its monthly spending limit. An owner can raise it at https://account.amalgament.com/billing. Reading and searching still work.";
pub const NOT_MEMBER: &str = "Your session for this workspace ended, or you are no longer a member of it. Sign in again to keep going.";
pub const PAUSED: &str = "Agent actions are paused for a moment. Try again shortly.";
pub const NOT_CHARGED_YET: &str = "This action is past today's free allowance, and charging for it isn't switched on yet. It resets at midnight UTC. Reading and searching still work.";
pub const SUPPORT_NO_BUDGET: &str =
    "Amalgament support has no budget for this here. Reading, searching and writing still work.";
pub const STAFF_LIMIT_REACHED: &str = "Staff write limit reached for today. It resets at midnight UTC. Reading and searching still work.";
pub const BLOCKED_TEXT: &str = "This tool is not available to connected agents yet. It runs code, long jobs or AI that a connected agent cannot start; use it in the app instead.";
/// What an in-app session's delete is answered with when no approved egress
/// card covers it.
pub const IN_APP_DELETE_NOT_APPROVED: &str = "This delete was not approved on its card, so nothing was deleted. Ask the person to approve it when the card appears.";
pub const CONFIRM_DELETE_IN_WORKSPACE: &str = "This deletes something, and deletes always ask you first; a connected agent cannot ask here yet. Delete it in the workspace instead. To stop a routine without deleting it, pause it with UpdateRoutine.";
pub const RATE_LIMITED: &str =
    "Too many requests from this agent. Slow down and try again shortly.";

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The authentication service's admission, behind a seam for tests.
pub trait ActionGate: Send + Sync {
    fn admit<'a>(
        &'a self,
        user: &'a str,
        tool: &'a str,
        units: AgentActionUnits,
    ) -> BoxFuture<'a, Result<AgentActionAdmission, ()>>;
    /// Report how an admitted action's tool ended.
    fn finish<'a>(&'a self, user: &'a str, action: Uuid, succeeded: bool) -> BoxFuture<'a, ()>;
}

impl ActionGate for AuthServiceClient {
    fn admit<'a>(
        &'a self,
        user: &'a str,
        tool: &'a str,
        units: AgentActionUnits,
    ) -> BoxFuture<'a, Result<AgentActionAdmission, ()>> {
        Box::pin(async move {
            self.amalgament_admit_agent_action(user, tool, units)
                .await
                .map_err(
                    |error| tracing::warn!(error = ?error, "agent action admission unavailable"),
                )
        })
    }

    fn finish<'a>(&'a self, user: &'a str, action: Uuid, succeeded: bool) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Err(error) = self
                .amalgament_finish_agent_action(user, action, succeeded)
                .await
            {
                // An unsettled action is never charged: a lost success is
                // undercharged, never overcharged.
                tracing::warn!(error = ?error, %action, succeeded, "finishing an agent action did not reach the service");
            }
        })
    }
}

/// Per-person limits, held in this process (per replica, reset on restart).
pub struct RateLimiter {
    burst_per_second: f64,
    per_day: u64,
    state: Mutex<HashMap<String, Bucket>>,
}

struct Bucket {
    tokens: f64,
    refilled: Instant,
    day: u64,
    today: u64,
}

fn utc_day() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() / 86_400)
        .unwrap_or(0)
}

impl RateLimiter {
    pub fn new(burst_per_second: u32, per_day: u64) -> Self {
        Self {
            burst_per_second: f64::from(burst_per_second.max(1)),
            per_day,
            state: Mutex::new(HashMap::new()),
        }
    }

    /// Take one call for `user`; false when over the burst or the day.
    pub fn allow(&self, user: &str) -> bool {
        let now = Instant::now();
        let today = utc_day();
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        let bucket = state.entry(user.to_owned()).or_insert(Bucket {
            tokens: self.burst_per_second,
            refilled: now,
            day: today,
            today: 0,
        });
        if bucket.day != today {
            bucket.day = today;
            bucket.today = 0;
        }
        let elapsed = now.duration_since(bucket.refilled).as_secs_f64();
        bucket.tokens =
            (bucket.tokens + elapsed * self.burst_per_second).min(self.burst_per_second);
        bucket.refilled = now;
        if bucket.tokens < 1.0 || bucket.today >= self.per_day {
            return false;
        }
        bucket.tokens -= 1.0;
        bucket.today += 1;
        true
    }
}

/// What to do with one call before it runs.
pub enum Admitted {
    /// Run it, then finish `action` with the outcome.
    Run { action: Option<Uuid> },
    /// Do not run it; return this text as the tool's error.
    Refuse(&'static str),
}

/// Metering and limits for the public MCP server.
pub struct AgentActions {
    gate: Option<Arc<dyn ActionGate>>,
    limiter: Option<RateLimiter>,
    /// The AI credit check agent sessions take before they start; present
    /// whenever the gate is.
    session_credit: Option<Arc<dyn AiAdmissionService>>,
}

impl AgentActions {
    /// From the service configuration: `AMALGAMENT_AGENT_ACTIONS` charges
    /// writes and refuses code runs; `AMALGAMENT_MCP_RATE_LIMITS` with
    /// `AMALGAMENT_MCP_BURST_PER_SECOND` and `AMALGAMENT_MCP_CALLS_PER_DAY`
    /// limits each person (sized from a stress case, to be set from use).
    pub fn from_config(
        config: &crate::config::Config,
        auth: Option<Arc<AuthServiceClient>>,
        admission: Arc<dyn AiAdmissionService>,
    ) -> Self {
        let gate = config.amalgament_agent_actions.then(|| match auth {
            Some(client) => client as Arc<dyn ActionGate>,
            None => {
                tracing::error!("AMALGAMENT_AGENT_ACTIONS is on without an authentication service key; agent writes are refused");
                Arc::new(Unreachable) as Arc<dyn ActionGate>
            }
        });
        let limiter = config.amalgament_mcp_rate_limits.then(|| {
            RateLimiter::new(
                config.amalgament_mcp_burst_per_second,
                config.amalgament_mcp_calls_per_day,
            )
        });
        let session_credit = gate.is_some().then_some(admission);
        Self {
            gate,
            limiter,
            session_credit,
        }
    }

    #[cfg(test)]
    pub fn new(gate: Option<Arc<dyn ActionGate>>, limiter: Option<RateLimiter>) -> Self {
        Self {
            gate,
            limiter,
            session_credit: None,
        }
    }

    /// Check agent sessions' AI credit with `admission`.
    #[cfg(test)]
    pub fn with_session_credit(mut self, admission: Arc<dyn AiAdmissionService>) -> Self {
        self.session_credit = Some(admission);
        self
    }

    /// Off: every call runs, unmetered.
    pub fn off() -> Self {
        Self {
            gate: None,
            limiter: None,
            session_credit: None,
        }
    }

    /// Decide a call another meter charges (an outside action): only the
    /// per-person rate limit applies here.
    pub fn admit_rate_limited(&self, user: &str) -> Admitted {
        if let Some(limiter) = &self.limiter
            && !limiter.allow(user)
        {
            return Admitted::Refuse(RATE_LIMITED);
        }
        Admitted::Run { action: None }
    }

    /// Decide one call from the workspace's own AI (an in-app chat session
    /// through the egress; see `public_mcp::in_app`). It is charged as the
    /// in-process engine charges the same call in chat: never as an agent
    /// action (owner decision 2026-11-25). It may use the blocked tools the
    /// in-process engine offers in chat ([`IN_APP_UNBLOCKED`]). Rate limits,
    /// the other refusals and the AI credit checks before starting work
    /// still apply. A delete runs
    /// only when its egress card was approved (`delete_approved`).
    pub async fn admit_in_app(
        &self,
        user: &str,
        tool: &str,
        arguments: &serde_json::Value,
        delete_approved: bool,
    ) -> Admitted {
        if let Some(limiter) = &self.limiter
            && !limiter.allow(user)
        {
            return Admitted::Refuse(RATE_LIMITED);
        }
        let class = classify(tool);
        if class == ActionClass::ConfirmInWorkspace || deletes(MACRO_SERVER_SLUG, tool, arguments) {
            return if delete_approved {
                Admitted::Run { action: None }
            } else {
                Admitted::Refuse(IN_APP_DELETE_NOT_APPROVED)
            };
        }
        if self.gate.is_none() {
            return Admitted::Run { action: None };
        }
        match class {
            ActionClass::Blocked if !IN_APP_UNBLOCKED.contains(&tool) => {
                Admitted::Refuse(BLOCKED_TEXT)
            }
            ActionClass::AgentSession if runs_the_agent(tool, arguments) => {
                self.admit_ai(user, AiFeature::AgentSession).await
            }
            ActionClass::Routine if tool != "UpdateRoutine" => {
                self.admit_ai(user, AiFeature::Automation).await
            }
            _ => Admitted::Run { action: None },
        }
    }

    /// Decide one call before it runs.
    pub async fn admit(&self, user: &str, tool: &str, arguments: &serde_json::Value) -> Admitted {
        if let Some(limiter) = &self.limiter
            && !limiter.allow(user)
        {
            return Admitted::Refuse(RATE_LIMITED);
        }
        let class = classify(tool);
        // Deletes always ask, metered or not: it is not a billing rule.
        if class == ActionClass::ConfirmInWorkspace
            || deletes(MACRO_SERVER_SLUG, tool, arguments)
        {
            return Admitted::Refuse(CONFIRM_DELETE_IN_WORKSPACE);
        }
        let Some(gate) = &self.gate else {
            return Admitted::Run { action: None };
        };
        match class {
            ActionClass::Blocked => return Admitted::Refuse(BLOCKED_TEXT),
            ActionClass::Read
            | ActionClass::Import
            | ActionClass::Connection
            | ActionClass::ConnectedApp => {
                return Admitted::Run { action: None };
            }
            ActionClass::AgentSession if !runs_the_agent(tool, arguments) => {
                return Admitted::Run { action: None };
            }
            ActionClass::AgentSession => {
                return self.admit_ai(user, AiFeature::AgentSession).await;
            }
            ActionClass::ConfirmInWorkspace => {
                return Admitted::Refuse(CONFIRM_DELETE_IN_WORKSPACE);
            }
            ActionClass::Routine if tool == "UpdateRoutine" => {
                return Admitted::Run { action: None };
            }
            ActionClass::Routine => return self.admit_ai(user, AiFeature::Automation).await,
            ActionClass::Write | ActionClass::Bulk => {}
        }
        match gate.admit(user, tool, units(class, arguments)).await {
            Ok(AgentActionAdmission::NotLinked) => Admitted::Run { action: None },
            Ok(AgentActionAdmission::Allowed { action }) => Admitted::Run { action },
            Ok(AgentActionAdmission::Denied(PlatformCreditDenial::NoCredit)) => {
                Admitted::Refuse(NO_CREDIT)
            }
            Ok(AgentActionAdmission::Denied(PlatformCreditDenial::LimitReached)) => {
                Admitted::Refuse(LIMIT_REACHED)
            }
            Ok(AgentActionAdmission::Denied(PlatformCreditDenial::NotMember)) => {
                Admitted::Refuse(NOT_MEMBER)
            }
            // Agent actions are checked as such, so a prepaid platform never
            // answers this for them; refuse rather than run unchecked.
            Ok(AgentActionAdmission::Denied(PlatformCreditDenial::PrepaidRequired)) => {
                Admitted::Refuse(PAUSED)
            }
            Ok(AgentActionAdmission::Denied(PlatformCreditDenial::NotChargedYet)) => {
                Admitted::Refuse(NOT_CHARGED_YET)
            }
            Ok(AgentActionAdmission::Denied(PlatformCreditDenial::StaffLimitReached)) => {
                Admitted::Refuse(STAFF_LIMIT_REACHED)
            }
            Ok(AgentActionAdmission::Denied(PlatformCreditDenial::SupportNoBudget)) => {
                Admitted::Refuse(SUPPORT_NO_BUDGET)
            }
            // Refused when the platform cannot be reached (owner decision).
            Err(()) => Admitted::Refuse(PAUSED),
        }
    }

    /// An agent session starts or is prompted, or a routine is created or
    /// run, with no write charged, once the caller's AI credit allows
    /// `feature`.
    async fn admit_ai(&self, user: &str, feature: AiFeature) -> Admitted {
        let Some(credit) = &self.session_credit else {
            return Admitted::Run { action: None };
        };
        let Ok(user) = MacroUserIdStr::parse_from_str(user) else {
            return Admitted::Refuse(NOT_MEMBER);
        };
        match credit.admit(&user, feature).await {
            Ok(()) => Admitted::Run { action: None },
            Err(AiAdmissionError::Denied(
                DenyReason::SessionEnded | DenyReason::PlatformNotLinked,
            )) => Admitted::Refuse(NOT_MEMBER),
            // A support seat never owns a routine: the app's own words.
            Err(AiAdmissionError::Denied(DenyReason::SupportNoBudget))
                if feature == AiFeature::Automation =>
            {
                Admitted::Refuse(SUPPORT_SEAT_ROUTINE_REFUSAL)
            }
            Err(AiAdmissionError::Denied(DenyReason::SupportNoBudget)) => {
                Admitted::Refuse(SUPPORT_NO_BUDGET)
            }
            Err(AiAdmissionError::Denied(
                DenyReason::AllowanceExhausted
                | DenyReason::FreeAllowanceExhausted
                | DenyReason::OverageLimitReached
                | DenyReason::OveragePaymentFailed,
            )) => Admitted::Refuse(NO_CREDIT),
            Err(AiAdmissionError::Unavailable) => Admitted::Refuse(PAUSED),
        }
    }

    /// The tool ended: a success is charged, a failure is not.
    pub async fn finish(&self, user: &str, action: Option<Uuid>, succeeded: bool) {
        if let (Some(gate), Some(action)) = (&self.gate, action) {
            gate.finish(user, action, succeeded).await;
        }
    }
}

/// A gate with no authentication service: every write is refused.
struct Unreachable;

impl ActionGate for Unreachable {
    fn admit<'a>(
        &'a self,
        _user: &'a str,
        _tool: &'a str,
        _units: AgentActionUnits,
    ) -> BoxFuture<'a, Result<AgentActionAdmission, ()>> {
        Box::pin(async { Err(()) })
    }
    fn finish<'a>(&'a self, _user: &'a str, _action: Uuid, _succeeded: bool) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}
