//! Configuration acceptance policy. Runtime provisioning belongs to execution only.

use std::sync::Arc;

use agent_session::domain::routines::{RoutineSessions, ValidateRoutineSession};
use anyhow::Result;
use macro_user_id::user_id::MacroUserIdStr;
use routine_program::{ProgramError, RoutineProgram};
use serde_json::Value;

use super::{
    models::{ResolvedTaskTarget, task_worker},
    ports::{RoutineWorkers, TaskTargetValidator},
};

/// Safe configuration failures, independent of transport status codes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TargetValidationError {
    #[error("invalid routine task; add steps, or select a model or agent and provide instructions")]
    InvalidTask,
    /// The steps break a structural rule; the message says which.
    #[error("{0}")]
    InvalidProgram(#[from] ProgramError),
    /// The scheduler has no session domain to authorize agents or apps with.
    #[error("this scheduler cannot check agents or required apps")]
    SessionsUnavailable,
    #[error("this routine selects an agent; reload or upgrade your client before updating")]
    ExplicitAgentRequired,
    #[error("this routine requires apps; reload or upgrade your client before updating")]
    ExplicitAppsRequired,
    #[error("worker routines are not enabled")]
    WorkersDisabled,
    #[error("this routine runs a worker; reload or upgrade your client before updating")]
    ExplicitWorkerRequired,
    #[error("this routine has steps; reload or upgrade your client before updating")]
    ExplicitStepsRequired,
}

/// Default acceptance policy for composition roots without a session domain.
pub struct ModelOnlyTargets;

impl TaskTargetValidator for ModelOnlyTargets {
    async fn validate_task(&self, task: &Value, _owner: &MacroUserIdStr<'static>) -> Result<()> {
        if worker_of(task)?.is_some() {
            return Err(TargetValidationError::WorkersDisabled.into());
        }
        let program = parse_program(task)?;
        // Agents and required apps need the session domain to authorize them.
        let agent = program.agent_steps().into_iter().any(|step| {
            matches!(
                ResolvedTaskTarget::of(step),
                Ok(ResolvedTaskTarget::Agent { .. })
            )
        });
        if agent || !program.mcp_servers.is_empty() {
            return Err(TargetValidationError::SessionsUnavailable.into());
        }
        Ok(())
    }
}

/// Authorizes every agent step's selection without opening a session or
/// checking runtime connectivity, so a self-hosted agent can be saved while
/// its runtime is offline.
pub struct TargetValidation<Sessions> {
    sessions: Arc<Sessions>,
    workers: Option<Arc<dyn RoutineWorkers>>,
}

impl<Sessions> TargetValidation<Sessions> {
    pub fn new(sessions: Arc<Sessions>) -> Self {
        Self {
            sessions,
            workers: None,
        }
    }

    /// Accept routines that select a worker the owner can open.
    pub fn with_workers(mut self, workers: Arc<dyn RoutineWorkers>) -> Self {
        self.workers = Some(workers);
        self
    }
}

impl<Sessions: RoutineSessions> TaskTargetValidator for TargetValidation<Sessions> {
    async fn validate_task(&self, task: &Value, owner: &MacroUserIdStr<'static>) -> Result<()> {
        if let Some(worker_id) = worker_of(task)? {
            let workers = self
                .workers
                .as_ref()
                .ok_or(TargetValidationError::WorkersDisabled)?;
            return workers.validate(owner, worker_id).await;
        }
        let program = parse_program(task)?;
        for step in program.agent_steps() {
            let (bot_id, model) = ResolvedTaskTarget::of(step)?.session_target();
            self.sessions
                .validate(ValidateRoutineSession {
                    owner: owner.clone(),
                    bot_id,
                    model: model.map(str::to_owned),
                    mcp_servers: program.mcp_servers.clone(),
                })
                .await?;
        }
        Ok(())
    }
}

/// The worker a task selects instead of a program, if any. A worker routine
/// needs no session, model or apps of its own, and is never read as a program.
fn worker_of(task: &Value) -> Result<Option<macro_uuid::Uuid>, TargetValidationError> {
    let worker = task_worker(task).map_err(|_| TargetValidationError::InvalidTask)?;
    let has_apps = task
        .get("mcp_servers")
        .and_then(Value::as_array)
        .is_some_and(|servers| !servers.is_empty());
    if worker.is_some() && has_apps {
        return Err(TargetValidationError::InvalidTask);
    }
    Ok(worker)
}

/// A stored task's program, checked structurally, each agent step with a target.
pub(super) fn parse_program(task: &Value) -> Result<RoutineProgram, TargetValidationError> {
    let program =
        RoutineProgram::from_task(task).map_err(|_| TargetValidationError::InvalidTask)?;
    program.validate()?;
    for step in program.agent_steps() {
        ResolvedTaskTarget::of(step).map_err(|_| TargetValidationError::InvalidTask)?;
    }
    Ok(program)
}

/// The raw JSON preserves absent versus explicit null without changing stored contracts.
/// Even a malformed historical selection must not be silently erased by an old client.
pub(super) fn require_explicit_selection(previous: &Value, incoming: &Value) -> Result<()> {
    if previous.get("agent").is_some_and(|agent| !agent.is_null())
        && incoming.get("agent").is_none()
        && incoming.get("steps").is_none()
    {
        return Err(TargetValidationError::ExplicitAgentRequired.into());
    }
    // Same for a worker: a client that predates workers omits the key, and
    // must not turn a worker routine into something else.
    if previous
        .get("worker")
        .is_some_and(|worker| !worker.is_null())
        && incoming.get("worker").is_none()
    {
        return Err(TargetValidationError::ExplicitWorkerRequired.into());
    }
    // Same for required apps: a client that predates them omits the key, and
    // an update must not drop the apps it never showed.
    if previous
        .get("mcp_servers")
        .and_then(Value::as_array)
        .is_some_and(|servers| !servers.is_empty())
        && incoming.get("mcp_servers").is_none()
    {
        return Err(TargetValidationError::ExplicitAppsRequired.into());
    }
    // A client that predates steps, or a tab loaded before they were added,
    // sends a single agent task; saving it would delete the steps.
    if previous.get("steps").is_some_and(|steps| !steps.is_null())
        && incoming.get("steps").is_none()
    {
        return Err(TargetValidationError::ExplicitStepsRequired.into());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod test;
