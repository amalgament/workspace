//! Run a routine's agent step without taking over session authorization or runtime policy.

use std::{sync::Arc, time::Duration};

use agent_runtime_protocol::domain::action::AgentActionId;
use agent_session::domain::{
    model::{AgentSessionId, SessionSource},
    routines::{
        PrepareRoutineSession, PromptRoutineSession, RoutineActionStatus, RoutineSessionAction,
        RoutineSessionError, RoutineSessions, ValidateRoutineSession,
    },
};
use anyhow::{Context, Result};
use bot_id::BotId;
use bots::domain::models::AgentMcpServer;
use macro_user_id::user_id::MacroUserIdStr;
use macro_uuid::Uuid;
use routine_program::AgentStep;
use trigger_context::{TriggerContext, TriggerOrigin};

use super::{
    execution::ExecutionHandle,
    models::{
        ExecutionResource, ExecutionResourceType, ResolvedTaskTarget, ScheduledAction, task_worker,
    },
    ports::{
        RoutineAgents, RoutineDeferred, RoutineEventReader, RoutineRun, RoutineWorkers,
        ScheduledAgentRunner, WorkerFiring, WorkerRunEnd,
    },
};

const INITIAL_POLL_DELAY: Duration = Duration::from_secs(1);
const MAX_POLL_DELAY: Duration = Duration::from_secs(10);
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_STATUS_FAILURES: u8 = 5;

/// Executes agent steps through the agent-session domain.
/// The shared executor bounds preparation and polling by its original deadline,
/// drops in-flight reads on timeout/shutdown, and invokes `cancel` separately.
pub struct TargetRunner<Sessions> {
    sessions: Arc<Sessions>,
}

impl<Sessions> TargetRunner<Sessions> {
    pub fn new(sessions: Arc<Sessions>) -> Self {
        Self { sessions }
    }
}

impl<Sessions: RoutineSessions> RoutineAgents for TargetRunner<Sessions> {
    async fn prepare(
        &self,
        action: &ScheduledAction,
        step: &AgentStep,
        apps: &[AgentMcpServer],
        handle: &mut ExecutionHandle,
    ) -> Result<()> {
        let owner = action.owner_user()?;
        let (bot_id, model) = ResolvedTaskTarget::of(step)?.session_target();
        // Recorded before any await, so cleanup reaches a partially prepared session.
        handle.agent = Some(bot_id);
        let identity = session_action(owner, handle, bot_id);
        let prepared = self
            .sessions
            .prepare(PrepareRoutineSession {
                repo_url: None,
                billing: Default::default(),
                instructions: None,
                selection: ValidateRoutineSession {
                    owner: identity.owner.clone(),
                    bot_id,
                    model: model.map(str::to_owned),
                    mcp_servers: apps.to_vec(),
                },
                session_id: identity.session_id,
                source: SessionSource::Routine,
                visibility: action.run_visibility.into(),
                origin: match (action.id, handle.firing) {
                    (Some(routine), Some(firing)) => TriggerOrigin::Routine { routine, firing },
                    _ => TriggerOrigin::Unknown,
                },
            })
            .await;
        match prepared {
            Ok(prepared) if prepared.session_id == identity.session_id => {
                retain_resource(handle);
                Ok(())
            }
            Ok(_) => Err(RoutineSessionError::SessionMismatch.into()),
            // A definitive admission refusal created no session. Preserve the
            // shared type for HTTP mapping and resource-free executor cleanup.
            Err(RoutineSessionError::Admission(error)) => Err(error.into()),
            Err(error) => {
                // ModelMismatch proves the requested owner/session was established.
                // Other ambiguous failures may have persisted it too; a safe,
                // owner-checked snapshot can establish existence, never replay prepare.
                let uncertain = matches!(
                    error,
                    RoutineSessionError::OperationFailed
                        | RoutineSessionError::RuntimeUnavailable
                        | RoutineSessionError::SessionMismatch
                );
                if error == RoutineSessionError::ModelMismatch
                    || (uncertain
                        && matches!(
                            tokio::time::timeout(STATUS_TIMEOUT, self.sessions.status(identity))
                                .await,
                            Ok(Ok(_))
                        ))
                {
                    retain_resource(handle);
                }
                Err(error.into())
            }
        }
    }

    async fn run(
        &self,
        owner: &MacroUserIdStr<'static>,
        handle: &ExecutionHandle,
        prompt: String,
        context: Option<TriggerContext>,
    ) -> Result<()> {
        let bot_id = handle.agent.context("agent session was not prepared")?;
        let resource = handle
            .resource
            .as_ref()
            .context("agent session was not prepared")?;
        anyhow::ensure!(
            resource.resource_type == ExecutionResourceType::Agent
                && resource.id == handle.session_id.to_string(),
            "expected prepared agent session"
        );
        let identity = session_action(owner, handle, bot_id);
        let accepted = self
            .sessions
            .prompt(PromptRoutineSession {
                action: identity.clone(),
                prompt,
                context,
            })
            .await?;
        if accepted.action_id != identity.action_id {
            return Err(RoutineSessionError::PromptDeliveryUnknown.into());
        }
        self.await_completion(identity).await
    }

    async fn cancel(
        &self,
        owner: &MacroUserIdStr<'static>,
        handle: &ExecutionHandle,
    ) -> Result<()> {
        // Also stop partially prepared sessions; resource may still be None.
        let Some(bot_id) = handle.agent else {
            return Ok(());
        };
        self.sessions
            .cancel(session_action(owner, handle, bot_id))
            .await?;
        Ok(())
    }
}

impl<Sessions: RoutineSessions> TargetRunner<Sessions> {
    async fn await_completion(&self, identity: RoutineSessionAction) -> Result<()> {
        let mut delay = INITIAL_POLL_DELAY;
        let mut failures = 0;
        loop {
            // Snapshot immediately: a fast runtime may finish before prompt returns.
            // No detached tasks or fresh execution deadline: the executor's remaining
            // budget bounds this entire loop, including each read and backoff sleep.
            let status =
                tokio::time::timeout(STATUS_TIMEOUT, self.sessions.status(identity.clone()))
                    .await
                    .unwrap_or(Err(RoutineSessionError::OperationFailed));
            match status {
                Ok(RoutineActionStatus::Succeeded) => return Ok(()),
                Ok(RoutineActionStatus::Failed(reason)) => {
                    anyhow::bail!("initial agent action failed: {reason:?}");
                }
                Ok(RoutineActionStatus::Pending(_)) => failures = 0,
                Err(error) => {
                    failures += 1;
                    if !matches!(
                        error,
                        RoutineSessionError::OperationFailed
                            | RoutineSessionError::RuntimeUnavailable
                    ) || failures >= MAX_STATUS_FAILURES
                    {
                        return Err(error.into());
                    }
                }
            }
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(MAX_POLL_DELAY);
        }
    }
}

fn session_action(
    owner: &MacroUserIdStr<'static>,
    handle: &ExecutionHandle,
    bot_id: BotId,
) -> RoutineSessionAction {
    RoutineSessionAction {
        owner: owner.clone(),
        bot_id,
        session_id: AgentSessionId::new_from_uuid(handle.session_id),
        action_id: AgentActionId::from_uuid(handle.action_id),
    }
}

fn retain_resource(handle: &mut ExecutionHandle) {
    handle.resource = Some(ExecutionResource {
        resource_type: ExecutionResourceType::Agent,
        id: handle.session_id.to_string(),
    });
}

/// Runs routines whose task selects a worker ([`task_worker`]) and hands every
/// other routine to `inner` untouched. A worker run opens no session: the
/// worker runs as the routine's owner with the firing as its input, and the
/// run is recorded under the handle's own id.
pub struct WorkerRoutines<Inner, Events> {
    inner: Inner,
    events: Arc<Events>,
    workers: Option<Arc<dyn RoutineWorkers>>,
}

impl<Inner, Events> WorkerRoutines<Inner, Events> {
    pub fn new(inner: Inner, events: Arc<Events>) -> Self {
        Self {
            inner,
            events,
            workers: None,
        }
    }

    /// Run routines that select a worker; without this they fail to start.
    pub fn with_workers(mut self, workers: Arc<dyn RoutineWorkers>) -> Self {
        self.workers = Some(workers);
        self
    }
}

impl<Inner: ScheduledAgentRunner, Events: RoutineEventReader> ScheduledAgentRunner
    for WorkerRoutines<Inner, Events>
{
    async fn prepare(&self, action: &ScheduledAction, handle: &mut ExecutionHandle) -> Result<()> {
        if task_worker(&action.task)?.is_none() {
            return self.inner.prepare(action, handle).await;
        }
        anyhow::ensure!(self.workers.is_some(), "workers do not run on this server");
        handle.resource = Some(ExecutionResource {
            resource_type: ExecutionResourceType::Worker,
            id: handle.session_id.to_string(),
        });
        Ok(())
    }

    async fn run(
        &self,
        action: &ScheduledAction,
        handle: &mut ExecutionHandle,
        firing: RoutineRun<'_>,
    ) -> Result<()> {
        match task_worker(&action.task)? {
            Some(worker) => self.run_worker(action, worker, firing).await,
            None => self.inner.run(action, handle, firing).await,
        }
    }

    async fn cancel(&self, action: &ScheduledAction, handle: &ExecutionHandle) -> Result<()> {
        // A worker run ends at its own time limit; there is no session.
        if task_worker(&action.task)?.is_some() {
            return Ok(());
        }
        self.inner.cancel(action, handle).await
    }
}

impl<Inner, Events: RoutineEventReader> WorkerRoutines<Inner, Events> {
    /// Run the routine's worker as its owner, with the firing as its input:
    /// the trigger, and for an event its name and content when readable.
    async fn run_worker(
        &self,
        action: &ScheduledAction,
        worker: Uuid,
        firing: RoutineRun<'_>,
    ) -> Result<()> {
        let workers = self
            .workers
            .as_ref()
            .context("workers do not run on this server")?;
        let owner = action.owner_user()?.clone();
        let routine_id = action.id.context("persisted action required")?;
        let (input, worker_firing) = match firing {
            RoutineRun::Scheduled { scheduled_for } => (
                serde_json::json!({"trigger": "schedule", "scheduledFor": scheduled_for}),
                WorkerFiring::Scheduled { scheduled_for },
            ),
            RoutineRun::Manual { requested_at } => (
                serde_json::json!({"trigger": "manual", "requestedAt": requested_at}),
                WorkerFiring::Manual { requested_at },
            ),
            RoutineRun::Event(run) => {
                let content = match self.events.read_event(&owner, run).await {
                    Ok(event) => serde_json::to_value(event).ok(),
                    Err(error) => {
                        tracing::warn!(error = ?error, "routine event unreadable; the worker gets its name only");
                        None
                    }
                };
                (
                    serde_json::json!({
                        "trigger": "event",
                        "event": run.pending.event.event_name().as_str(),
                        "content": content,
                    }),
                    WorkerFiring::Event {
                        event_id: run.pending.event.event_id().into(),
                    },
                )
            }
        };
        match workers
            .run(&owner, routine_id, worker, input, worker_firing)
            .await?
        {
            WorkerRunEnd::Succeeded => Ok(()),
            WorkerRunEnd::NotCompleted(reason) => Err(anyhow::anyhow!(reason)),
            WorkerRunEnd::Busy(reason) => Err(RoutineDeferred(reason).into()),
        }
    }
}

#[cfg(test)]
mod test;
