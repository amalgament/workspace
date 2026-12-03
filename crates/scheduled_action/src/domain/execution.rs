#[cfg(test)]
mod test;

use std::{sync::Arc, time::Duration};

use ai_billing::{AiAdmissionError, AiAdmissionService, DisabledAiAdmissionService};
use ai_usage::AiFeature;
use anyhow::{Context, Result};
use bot_id::BotId;
use chrono::{DateTime, Utc};
use macro_uuid::{Uuid, generate_uuid_v7};
use routine_program::{RoutineProgram, StepRecord};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use tracing::Instrument;

use crate::domain::due_rows::{
    DateColumnTrigger, DueBoundary, DueRows, NoDueRows, NoRowsDue, RECHECK_AFTER, due_window,
};
use crate::domain::event_runs::{
    AuthorizedEventRun, ClaimToken, ClaimedEventRun, EventExecutionResult, EventExecutor,
    EventRunOutcome, PendingEventRun,
};
use crate::domain::event_trigger::{DatabaseRows, EventId, EventReference};
use crate::domain::models::{
    ActionExecutionRecord, ExecutionResource, ExecutionResult, InProgressExecution,
    MAX_ACTION_TIME, ResolvedTaskTarget, RunHistory, RunInfo, ScheduledAction,
    ScheduledActionUpdate, SupportSeatOwnerSkipped, task_worker,
};
use crate::domain::ports::{
    FinishedRoutineRun, NoPlatformRoles, PlatformSupportRoles, RoutineDeferred, RoutineRun,
    RoutineRunObserver, RunEnd, RunTarget, RunTrigger, ScheduledActionExecutor,
    ScheduledActionLiveUpdate, ScheduledActionRepo, ScheduledAgentRunner, owner_is_support,
};

/// Run identity allocated before any awaited preparation. Runners can cancel
/// partially created remote sessions even when preparation never returns.
#[derive(Debug)]
pub struct ExecutionHandle {
    /// The run's id, available before preparation starts: the id of the agent
    /// session its Ask AI step opens and of its history record. A claimed run
    /// uses its claim's token ([`Self::for_run`]), so a routine created from
    /// that session or by the run's code can be traced to the run while the
    /// claim is held.
    pub session_id: Uuid,
    /// Caller-generated initial action ID for prompt delivery and status checks.
    pub action_id: Uuid,
    /// Set as soon as resource existence is established, even if preparation later fails.
    /// Runs whose steps never reach an agent have no transcript.
    pub resource: Option<ExecutionResource>,
    /// The persona whose session this run opened or tried to open, for cleanup.
    /// At most one agent runs per run, under the preallocated ids above.
    pub agent: Option<BotId>,
    /// What each step did so far, kept even when the run fails or is cut short.
    pub steps: Vec<StepRecord>,
    /// The routine's earlier runs, as its code reads them.
    pub history: RunHistory,
    /// What started this run and when, once the runner knows.
    pub run: Option<RunInfo>,
    /// What fired the routine, for the session this run opens.
    pub firing: Option<trigger_context::origin::RoutineCause>,
    // Cancellation during admission must not contact a runner that never started.
    preparation_started: bool,
    // Started was published, so Stopped must follow even without a transcript.
    announced: bool,
}

impl Default for ExecutionHandle {
    fn default() -> Self {
        Self {
            session_id: generate_uuid_v7(),
            action_id: generate_uuid_v7(),
            resource: None,
            agent: None,
            steps: Vec::new(),
            history: RunHistory::default(),
            run: None,
            firing: None,
            preparation_started: false,
            announced: false,
        }
    }
}

impl ExecutionHandle {
    /// The handle of the run that holds claim `token`.
    pub fn for_run(token: ClaimToken) -> Self {
        Self {
            session_id: token.as_uuid(),
            ..Self::default()
        }
    }
}

/// Shared execution path. Cron/manual calls return after tracked preparation;
/// event workers await it and own atomic event/history finalization and release.
pub struct InProcessExecutor<Rpo, Live, Runner> {
    repo: Arc<Rpo>,
    live_updates: Arc<Live>,
    runner: Arc<Runner>,
    admission: Arc<dyn AiAdmissionService>,
    observer: Arc<dyn RoutineRunObserver>,
    support_roles: Arc<dyn PlatformSupportRoles>,
    /// Reads the tables `date_column` routines watch, as their owners.
    due_rows: Arc<dyn DueRows>,
    tracker: TaskTracker,
    cancellation: CancellationToken,
}

impl<Rpo, Live, Runner> Clone for InProcessExecutor<Rpo, Live, Runner> {
    fn clone(&self) -> Self {
        Self {
            repo: self.repo.clone(),
            live_updates: self.live_updates.clone(),
            runner: self.runner.clone(),
            admission: self.admission.clone(),
            observer: self.observer.clone(),
            support_roles: self.support_roles.clone(),
            due_rows: self.due_rows.clone(),
            tracker: self.tracker.clone(),
            cancellation: self.cancellation.clone(),
        }
    }
}

impl<Rpo, Live, Runner> InProcessExecutor<Rpo, Live, Runner>
where
    Rpo: ScheduledActionRepo,
    Live: ScheduledActionLiveUpdate,
    Runner: ScheduledAgentRunner,
{
    /// Admission defaults off for compatibility; production must configure it
    /// with `with_admission` using the shared enforcement policy.
    pub fn new(
        repo: Arc<Rpo>,
        runner: Arc<Runner>,
        live_updates: Arc<Live>,
        tracker: TaskTracker,
        cancellation: CancellationToken,
    ) -> Self {
        Self {
            repo,
            runner,
            live_updates,
            admission: Arc::new(DisabledAiAdmissionService),
            observer: Arc::new(()),
            support_roles: Arc::new(NoPlatformRoles),
            due_rows: Arc::new(NoDueRows),
            tracker,
            cancellation,
        }
    }

    /// Configure model admission. Agent funding and admission belong to the
    /// session/harness service, not to the scheduler's model policy.
    pub fn with_admission(mut self, admission: Arc<dyn AiAdmissionService>) -> Self {
        self.admission = admission;
        self
    }

    /// Ask the platform whether a routine's owner now holds a support role.
    /// Production must configure it; without it only support seats are
    /// caught.
    pub fn with_support_roles(mut self, roles: Arc<dyn PlatformSupportRoles>) -> Self {
        self.support_roles = roles;
        self
    }

    /// Read the tables `date_column` routines watch through `due_rows`.
    /// Without it, such a routine's checks fail and hand out nothing.
    pub fn with_due_rows(mut self, due_rows: Arc<dyn DueRows>) -> Self {
        self.due_rows = due_rows;
        self
    }

    /// Tell `observer` about every run that starts and then ends.
    pub fn with_observer(mut self, observer: Arc<dyn RoutineRunObserver>) -> Self {
        self.observer = observer;
        self
    }

    /// A claimed `date_column` routine's check: the rows due since its
    /// boundary, handed out by advancing the boundary under the claim (see
    /// [`crate::domain::due_rows`]). `None` when no row is due: the check
    /// only moved the next one. A failed read hands nothing out and looks
    /// again after [`RECHECK_AFTER`].
    async fn take_due_rows(
        &self,
        action: &ScheduledAction,
        id: Uuid,
        token: ClaimToken,
        watched: &DateColumnTrigger,
    ) -> Result<Option<AuthorizedEventRun>> {
        let owner = action.owner_user()?;
        let now = Utc::now();
        let revision = action.configuration_revision;
        let stored = self.repo.due_boundary(&id, revision).await?;
        // A first check under this configuration watches from now: rows due
        // before the routine watched them never fire.
        let after = stored.unwrap_or_else(|| DueBoundary::through(now));
        let read = self.due_rows.rows(owner, watched, after.at).await;
        let (window, access, failed) = match read {
            Ok(read) => (due_window(after, now, read.rows), Some(read.access), None),
            Err(error) => {
                let quiet = crate::domain::due_rows::DueWindow {
                    rows: Vec::new(),
                    more_rows: 0,
                    through: after,
                    next_run_at: now + RECHECK_AFTER,
                };
                (quiet, None, Some(error))
            }
        };
        let advanced = self
            .repo
            .advance_due_window(
                &id,
                token,
                revision,
                stored,
                window.through,
                window.next_run_at,
                failed.is_some(),
            )
            .await?;
        if !advanced {
            // Another claim or configuration took over: it hands the window out.
            return Err(crate::domain::models::AlreadyRunningError { action_id: id }.into());
        }
        if let Some(error) = failed {
            // Told once, then hourly while the table stays unreadable; a
            // read that works in between starts the count again.
            let cause = short_cause(&error.to_string());
            if self.repo.note_due_read_failure(&id, token, now).await? {
                self.repo
                    .create_execution_record(ActionExecutionRecord::due_read_failed(
                        id, now, &cause,
                    ))
                    .await?;
            }
            return Err(anyhow::Error::new(error).context("couldn't read the watched table"));
        }
        let (Some(access), false) = (access, window.rows.is_empty()) else {
            return Ok(None);
        };
        let event = EventReference::rows_due(
            EventId::try_from(generate_uuid_v7())?,
            watched.database_id,
            DatabaseRows {
                table_id: watched.table_id,
                webhook_id: None,
                row_ids: window.rows,
                more_rows: window.more_rows,
                pipeline_id: None,
                stage_changes: Vec::new(),
            },
        );
        Ok(Some(AuthorizedEventRun {
            pending: PendingEventRun {
                action_id: id,
                revision,
                event,
                admitted_at: now,
            },
            access,
        }))
    }

    /// Admit Macro-funded model work (a model agent), open a leading agent's
    /// transcript, and announce the run. Programs without a leading agent
    /// start with none. Code's own AI calls are admitted by the API they call.
    async fn prepare(
        &self,
        action: &ScheduledAction,
        handle: &mut ExecutionHandle,
    ) -> Result<Option<ExecutionResource>> {
        let owner = action.owner_user()?.clone();
        let action_id = action.id.context("persisted action required")?;
        // Before any session, worker or AI: a routine whose owner is a
        // support seat (one saved before the save check, or a membership
        // converted since) is skipped, never run unbilled as staff.
        if owner_is_support(self.repo.as_ref(), self.support_roles.as_ref(), &owner).await? {
            return Err(SupportSeatOwnerSkipped.into());
        }
        // A worker routine has no program: it opens no session and admits
        // no model work here.
        let runs_model = if task_worker(&action.task)?.is_some() {
            false
        } else {
            let program = RoutineProgram::from_task(&action.task)
                .context("invalid routine task definition")?;
            program.agent_steps().into_iter().any(|step| {
                matches!(
                    ResolvedTaskTarget::of(step),
                    Ok(ResolvedTaskTarget::Model { .. })
                )
            })
        };
        if runs_model {
            self.admission.admit(&owner, AiFeature::Automation).await?;
        }
        // Code reads when the routine last ran; without it, it reads none.
        handle.history = self
            .repo
            .run_history(&action_id)
            .await
            .inspect_err(|error| tracing::warn!(?error, "routine run history unavailable"))
            .unwrap_or_default();
        handle.preparation_started = true;
        self.runner.prepare(action, handle).await?;
        // Retain the resource even if publishing Started stalls or is cancelled.
        let resource = handle.resource.clone();
        handle.announced = true;
        self.live_updates
            .publish_update(ScheduledActionUpdate::Started {
                owner,
                action_id,
                chat_id: resource.as_ref().and_then(ExecutionResource::chat_id),
                resource: resource.clone(),
            })
            .await;
        Ok(resource)
    }

    async fn cancel(
        &self,
        action: &ScheduledAction,
        handle: &ExecutionHandle,
        error: &anyhow::Error,
    ) {
        if !handle.preparation_started
            || (handle.resource.is_none() && error.is::<AiAdmissionError>())
        {
            return;
        }
        match tokio::time::timeout(CANCELLATION_TIMEOUT, self.runner.cancel(action, handle)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(?error, action_id=?action.id, "runner cancellation failed")
            }
            Err(error) => {
                tracing::warn!(?error, action_id=?action.id, "runner cancellation timed out")
            }
        }
    }

    /// The name of the routine a sub-routine follows, for its run's
    /// notification. A failed read only leaves the name out.
    async fn parent_name(&self, action: &ScheduledAction) -> Option<String> {
        let parent = action.parent_id()?;
        let read = tokio::time::timeout(BOOKKEEPING_TIMEOUT, self.repo.get_action(&parent)).await;
        match read {
            Ok(Ok(parent)) => parent.map(|parent| parent.name),
            Ok(Err(error)) => {
                tracing::warn!(?error, "could not read a sub-routine's parent");
                None
            }
            Err(_) => None,
        }
    }

    /// Close a run that was announced or established a transcript.
    async fn stopped(&self, action: &ScheduledAction, handle: &ExecutionHandle, is_success: bool) {
        if !handle.announced && handle.resource.is_none() {
            return;
        }
        if let (Ok(owner), Some(action_id)) = (action.owner_user(), action.id) {
            let resource = handle.resource.clone();
            self.live_updates
                .publish_update(ScheduledActionUpdate::Stopped {
                    owner: owner.clone(),
                    action_id,
                    chat_id: resource.as_ref().and_then(ExecutionResource::chat_id),
                    resource,
                    is_success,
                })
                .await;
        }
    }
}

/// How long after an event a run that could not start yet keeps going
/// back to waiting.
const DEFERRAL_WINDOW: chrono::TimeDelta = chrono::TimeDelta::hours(1);

const BOOKKEEPING_TIMEOUT: Duration = Duration::from_secs(10);
const CANCELLATION_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
#[error("scheduled action cancelled")]
struct ExecutionCancelled;

/// Bound preparation and execution by the claim's original deadline. Dropping
/// the operation triggers local session guards; bounded remote cancellation is
/// attempted separately before bookkeeping.
async fn bounded<T>(
    deadline: DateTime<Utc>,
    cancellation: impl Future<Output = ()> + Send,
    operation: impl Future<Output = Result<T>> + Send,
) -> Result<T> {
    let remaining = (deadline - Utc::now()).to_std().unwrap_or_default();
    anyhow::ensure!(!remaining.is_zero(), "scheduled action deadline exceeded");
    tokio::select! {
        biased;
        _ = cancellation => Err(ExecutionCancelled.into()),
        _ = tokio::time::sleep(remaining) => anyhow::bail!("scheduled action deadline exceeded"),
        result = operation => result,
    }
}

/// Most characters of a failure's cause a run record repeats.
const MAX_CAUSE_CHARS: usize = 200;

/// A failure's cause, cut to [`MAX_CAUSE_CHARS`] on a character boundary.
fn short_cause(cause: &str) -> String {
    let mut short: String = cause.chars().take(MAX_CAUSE_CHARS).collect();
    if short.len() < cause.len() {
        short.push('…');
    }
    short
}

fn finished_run(
    action: &ScheduledAction,
    parent_name: Option<String>,
    trigger: RunTrigger,
    started_at: DateTime<Utc>,
    result: &Result<()>,
) -> Option<FinishedRoutineRun> {
    let target = match RoutineProgram::from_task(&action.task) {
        _ if matches!(task_worker(&action.task), Ok(Some(_))) => RunTarget::Worker,
        Ok(program) => match program.agent_steps().first() {
            Some(step) => match ResolvedTaskTarget::of(step) {
                Ok(ResolvedTaskTarget::Model { .. }) => RunTarget::Model,
                Ok(ResolvedTaskTarget::Agent { .. }) => RunTarget::Agent,
                Err(_) => RunTarget::Unknown,
            },
            None => RunTarget::Steps,
        },
        Err(_) => RunTarget::Unknown,
    };
    let end = match result {
        Ok(()) => RunEnd::Succeeded,
        Err(error) if error.is::<ExecutionCancelled>() => RunEnd::Interrupted,
        Err(error) => match error.downcast_ref::<AiAdmissionError>() {
            Some(error) if error.wants_payment() => RunEnd::AiLimitReached,
            _ => RunEnd::Failed,
        },
    };
    Some(FinishedRoutineRun {
        owner: action.owner_user().ok()?.clone(),
        routine_id: action.id?,
        routine_name: action.name.clone(),
        parent_name,
        trigger,
        target,
        end,
        duration: Utc::now() - started_at,
    })
}

fn execution_record(
    action: &ScheduledAction,
    handle: &ExecutionHandle,
    started_at: DateTime<Utc>,
    result: &Result<()>,
) -> ActionExecutionRecord {
    let resource = handle.resource.clone();
    let end_time = Utc::now();
    ActionExecutionRecord {
        id: Some(handle.session_id),
        action_id: action.id.expect("claimed actions are persisted"),
        resource_id: resource.as_ref().map(|resource| resource.id.clone()),
        start_time: started_at,
        end_time,
        is_success: result.is_ok(),
        result: serde_json::to_value(
            ExecutionResult::new(resource, result.as_ref().err().map(ToString::to_string))
                .with_steps(handle.steps.clone(), action.configuration_revision)
                .with_run(handle.run.clone()),
        )
        .expect("execution metadata is JSON serializable"),
        created_at: end_time,
    }
}

impl<Rpo, Live, Runner> ScheduledActionExecutor for InProcessExecutor<Rpo, Live, Runner>
where
    Rpo: ScheduledActionRepo,
    Live: ScheduledActionLiveUpdate,
    Runner: ScheduledAgentRunner,
{
    async fn execute_action(&self, action: ScheduledAction) -> Result<InProgressExecution> {
        action.owner_user()?;
        anyhow::ensure!(!self.cancellation.is_cancelled(), "executor is stopping");
        let id = action.id.context("persisted action required")?;
        let start_time = Utc::now();
        let deadline = start_time + MAX_ACTION_TIME;
        // The claim is fenced to `next_run_at`, so a run started once it is
        // due consumes that firing, whoever started it.
        let firing = match action.next_run_at {
            Some(scheduled_for) if scheduled_for <= start_time => {
                RoutineRun::Scheduled { scheduled_for }
            }
            _ => RoutineRun::Manual {
                requested_at: start_time,
            },
        };

        // Track preparation too: cancellation of an HTTP request must not leak
        // a claim or abandon a run after creating its resource.
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let executor = self.clone();
        // The run outlives the request that started it; keep it on that trace.
        let span = tracing::info_span!("routine.execute", action_id = %id);
        let run = async move {
            let claim = bounded(
                deadline,
                executor.cancellation.cancelled(),
                executor
                    .repo
                    .claim_action(&id, action.configuration_revision, action.next_run_at),
            )
            .await;
            let token = match claim {
                Ok(token) => token,
                Err(error) => {
                    let _ = ready_tx.send(Err(error));
                    return;
                }
            };
            // A date_column routine's firing is its due rows: taking them
            // advances its boundary under the claim, which consumes the
            // firing. A check that found none ran nothing.
            let mut due = None;
            if let (Some(watched), RoutineRun::Scheduled { .. }) =
                (action.trigger.date_column(), &firing)
            {
                match executor.take_due_rows(&action, id, token, watched).await {
                    Ok(Some(run)) => due = Some(run),
                    taken => {
                        let release = executor.repo.release_action(&id, token);
                        if !matches!(
                            tokio::time::timeout(BOOKKEEPING_TIMEOUT, release).await,
                            Ok(Ok(()))
                        ) {
                            tracing::error!(action_id = %id, "failed to release action claim");
                        }
                        let _ = ready_tx.send(Err(match taken {
                            Ok(_) => NoRowsDue.into(),
                            Err(error) => error,
                        }));
                        return;
                    }
                }
            }
            let firing = match &due {
                Some(run) => RoutineRun::Event(run),
                None => firing,
            };
            // Consume a scheduled firing before anything runs. If this process
            // dies mid-run, its claim goes stale and the poller would otherwise
            // find the same firing due and repeat every step's side effects;
            // a lost firing beats a doubled one.
            if matches!(firing, RoutineRun::Scheduled { .. }) {
                let consumed = tokio::time::timeout(
                    BOOKKEEPING_TIMEOUT,
                    executor.repo.update_next_run_at(&id),
                )
                .await;
                if !matches!(consumed, Ok(Ok(()))) {
                    // Running anyway would leave the firing due, so a failed
                    // run bookkeeping later could repeat every step. Give the
                    // claim back untouched; the poller retries the firing.
                    tracing::error!(action_id = %id, "failed to consume the scheduled firing");
                    let release = executor.repo.release_action(&id, token);
                    if !matches!(
                        tokio::time::timeout(BOOKKEEPING_TIMEOUT, release).await,
                        Ok(Ok(()))
                    ) {
                        tracing::error!(action_id = %id, "failed to release action claim");
                    }
                    let _ = ready_tx.send(Err(anyhow::anyhow!(
                        "Couldn't start this scheduled run; it will be retried."
                    )));
                    return;
                }
            }
            let mut ready_tx = Some(ready_tx);
            let mut handle = ExecutionHandle {
                firing: Some(firing.cause()),
                ..ExecutionHandle::for_run(token)
            };
            let result = bounded(deadline, executor.cancellation.cancelled(), async {
                let resource = executor.prepare(&action, &mut handle).await?;
                if let Some(ready_tx) = ready_tx.take() {
                    let _ = ready_tx.send(Ok(InProgressExecution {
                        action_id: id,
                        chat_id: resource.as_ref().and_then(ExecutionResource::chat_id),
                        resource,
                        run_id: Some(token.as_uuid()),
                    }));
                }
                executor.runner.run(&action, &mut handle, firing).await
            })
            .await;
            if let Err(error) = &result {
                executor.cancel(&action, &handle, error).await;
            }
            let trigger = match firing {
                RoutineRun::Scheduled { .. } => RunTrigger::Scheduled,
                RoutineRun::Event(run) => RunTrigger::Event(run.pending.event.event_name()),
                RoutineRun::Manual { .. } => RunTrigger::Manual,
            };
            let parent_name = executor.parent_name(&action).await;
            if let Some(run) = finished_run(&action, parent_name, trigger, start_time, &result) {
                executor.observer.run_finished(run);
            }
            let record = execution_record(&action, &handle, start_time, &result);
            let end_time = record.end_time;
            let bookkeeping = async {
                let _ = executor
                    .repo
                    .create_execution_record(record)
                    .await
                    .inspect_err(|error| {
                        tracing::error!(?error, action_id=?id, "failed to save execution record");
                    });
                let _ = executor.repo.update_last_executed(&id, end_time).await.inspect_err(|error| {
                    tracing::error!(?error, action_id=?id, "failed to update last executed time");
                });
                let _ = executor
                    .repo
                    .update_next_run_at(&id)
                    .await
                    .inspect_err(|error| {
                        tracing::error!(?error, action_id=?id, "failed to update next run time");
                    });
            };
            if tokio::time::timeout(BOOKKEEPING_TIMEOUT, bookkeeping)
                .await
                .is_err()
            {
                tracing::error!(action_id=?id, "execution bookkeeping timed out");
            }
            // Always attempt fenced release, even after failed preparation or
            // stalled history persistence. Never retry model/tool execution.
            let release = executor.repo.release_action(&id, token);
            match tokio::time::timeout(BOOKKEEPING_TIMEOUT, release).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    tracing::error!(?error, action_id=?id, "failed to release action claim")
                }
                Err(error) => tracing::error!(?error, action_id=?id, "claim release timed out"),
            }
            let _ = tokio::time::timeout(
                BOOKKEEPING_TIMEOUT,
                executor.stopped(&action, &handle, result.is_ok()),
            )
            .await;
            if let Err(error) = result {
                // The error can quote step content; it is kept in the
                // owner's run history, not in logs.
                tracing::error!(action_id = %id, "scheduled action execution failed");
                if let Some(ready_tx) = ready_tx {
                    let _ = ready_tx.send(Err(error));
                }
            }
        };
        self.tracker.spawn(run.instrument(span));
        ready_rx
            .await
            .context("failed to prepare scheduled action resource")?
    }
}

impl<Rpo, Live, Runner> EventExecutor for InProcessExecutor<Rpo, Live, Runner>
where
    Rpo: ScheduledActionRepo,
    Live: ScheduledActionLiveUpdate,
    Runner: ScheduledAgentRunner,
{
    async fn execute(
        &self,
        run: &ClaimedEventRun,
        cancellation: impl Future<Output = ()> + Send,
    ) -> EventExecutionResult {
        let mut handle = ExecutionHandle {
            firing: Some(RoutineRun::Event(&run.run).cause()),
            ..ExecutionHandle::for_run(run.token)
        };
        let shutdown = async {
            tokio::select! {
                _ = self.cancellation.cancelled() => {},
                _ = cancellation => {},
            }
        };
        let deadline = run.deadline.min(run.started_at + MAX_ACTION_TIME);
        let result = bounded(deadline, shutdown, async {
            self.prepare(&run.action, &mut handle).await?;
            self.runner
                .run(&run.action, &mut handle, RoutineRun::Event(&run.run))
                .await
        })
        .await;
        if let Err(error) = &result {
            self.cancel(&run.action, &handle, error).await;
        }
        let trigger = RunTrigger::Event(run.run.pending.event.event_name());
        let parent_name = self.parent_name(&run.action).await;
        if let Some(finished) =
            finished_run(&run.action, parent_name, trigger, run.started_at, &result)
        {
            self.observer.run_finished(finished);
        }
        let record = execution_record(&run.action, &handle, run.started_at, &result);
        let _ = tokio::time::timeout(
            BOOKKEEPING_TIMEOUT,
            self.stopped(&run.action, &handle, result.is_ok()),
        )
        .await;
        // No claim/release or history writes here: the worker finalizes with
        // run.token in the same transaction as the terminal queue transition.
        // Nothing ran: back to waiting, within the window, with no history
        // entry; past it the run fails like any other.
        let deferred = result
            .as_ref()
            .err()
            .is_some_and(|error| error.is::<RoutineDeferred>())
            && Utc::now() < run.run.pending.admitted_at + DEFERRAL_WINDOW;
        EventExecutionResult {
            outcome: match &result {
                Ok(()) => EventRunOutcome::Succeeded,
                Err(error) if error.is::<ExecutionCancelled>() => EventRunOutcome::Interrupted,
                Err(_) => EventRunOutcome::Failed,
            },
            record: (!deferred).then_some(record),
            deferred,
        }
    }
}
