//! Paying for agent37 machine time from the session owner's credits.
//!
//! The policy is the domain's ([`crate::domain::sandbox_billing`]); this is
//! where agent37 applies it:
//!
//! - spawn and resume hold the first slice before the instance is created or
//!   started ([`Agent37ContainerManager::fund_start`]);
//! - a background round every [`ALIVE_EVERY`] records running stretches
//!   alive and holds the next slice ahead of the held time; a refusal stops
//!   the instance (never deletes it) and settles;
//! - every stop (idle, shutdown, delete, failure, resize) settles the
//!   stretch that paid for the running time;
//! - every [`RECONCILE_EVERY`] the reconcile job closes stretches a lost
//!   harness left, and stops any of our running instances with no open
//!   stretch, alerting at error level.
//!
//! The price of a minute is agent37's running price for the instance's shape
//! ([`super::metering::Agent37Prices`]): vCPU, memory and disk while running.
//! A stopped instance's disk is not charged.

use std::collections::HashSet;
use std::str::FromStr as _;
use std::sync::Arc;

use agent_session::domain::model::AgentSessionId;
use ai_billing::domain::sandbox_time::{SandboxFundingError, StopReason};
use chrono::Utc;
use tracing::Instrument as _;

use super::client::{Instance, InstanceStatus};
use super::manager::{
    Agent37ContainerManager, Agent37ManagerState, KIND_LABEL, REPO_DIR, RUNNER_KIND,
};
use super::sizing::Shape;
use super::stops::stop_instance;
use super::types::InstanceId;
use crate::domain::error::{HarnessError, Result};
use crate::domain::sandbox_billing::{
    ALIVE_EVERY, FundedStretch, InstanceState, RECONCILE_EVERY, SandboxBilling, SandboxInstances,
    SandboxMeter, StoppedDiskMode, StoppedSandbox, StoppedVerdict,
};
use crate::outbound::provision::SESSION_LABEL;

#[cfg(test)]
mod test;

/// The recipe that says whether a sandbox's work is saved back.
const WORK_STATE_SCRIPT: &str = include_str!("work_state.sh");
const REPO_DIR_PLACEHOLDER: &str = "__REPO_DIR__";
const WORK_STATE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
const SECONDS_PER_DAY: u64 = 24 * 60 * 60;

/// The work-state recipe for the repository at `repo`, as one command.
pub(super) fn work_state_command(repo: &str) -> String {
    let script = WORK_STATE_SCRIPT.replace(REPO_DIR_PLACEHOLDER, repo);
    format!("bash -c '{}'", script.replace('\'', r"'\''"))
}

/// The recipe's answer: saved, unsaved, or `None` when it could not tell.
pub(super) fn parse_work_state(output: &str) -> Option<bool> {
    match output.lines().map(str::trim).rfind(|line| !line.is_empty()) {
        Some("SAVED") => Some(true),
        Some("UNSAVED") => Some(false),
        _ => None,
    }
}

/// Ask a running instance whether its work is saved back, before it stops.
/// `None` when billing is off (nothing records it) or the check failed.
pub(super) async fn probe_work(
    managed: &Agent37ManagerState,
    client: &super::client::Agent37Client,
    id: &InstanceId,
) -> Option<bool> {
    managed.meter.get()?;
    match client
        .exec(id, &work_state_command(REPO_DIR), WORK_STATE_TIMEOUT)
        .await
    {
        Ok(output) => parse_work_state(&output),
        Err(error) => {
            tracing::warn!(error = ?error, instance_id = %id, "sandbox work state unreadable; counted as unsaved");
            None
        }
    }
}

/// Record a stopped stretch's work state, when it was read.
pub(super) async fn record_work_in(
    managed: &Agent37ManagerState,
    stretch: Option<&FundedStretch>,
    saved: Option<bool>,
) {
    if let (Some(meter), Some(stretch), Some(saved)) = (managed.meter.get(), stretch, saved) {
        meter.record_work(stretch.run_id, saved).await;
    }
}

impl Agent37ManagerState {
    /// Give `session`'s record the stretch paying for it.
    pub(super) fn attach_stretch(&self, session: AgentSessionId, stretch: Option<FundedStretch>) {
        if let Some(mut record) = self.directory.get_mut(&session) {
            record.stretch = stretch;
        }
    }

    /// Take the stretch off `session`'s record, leaving it running.
    pub(super) fn take_stretch(&self, session: AgentSessionId) -> Option<FundedStretch> {
        self.directory.get_mut(&session)?.stretch.take()
    }

    /// Whether this process holds a stretch for `session`.
    pub(super) fn holds_stretch(&self, session: AgentSessionId) -> bool {
        self.directory
            .get(&session)
            .is_some_and(|record| record.stretch.is_some())
    }
}

impl Agent37ContainerManager {
    /// Charge sandbox time to session owners through `billing`. Without it
    /// nothing is charged, which is right only where AI is not prepaid.
    #[must_use]
    pub fn with_billing(self, billing: Arc<dyn SandboxBilling>) -> Self {
        if self.managed.meter.set(SandboxMeter::new(billing)).is_ok() {
            self.managed.tasks.spawn(meter_sandboxes(self.clone()));
        }
        self
    }

    /// Hold the first slice of a stretch for `session` before its instance
    /// is created or started. `None` when billing is off.
    pub(super) async fn fund_start(
        &self,
        session: AgentSessionId,
        shape: Option<Shape>,
    ) -> Result<Option<FundedStretch>> {
        let Some(meter) = self.managed.meter.get() else {
            return Ok(None);
        };
        // Fail closed: an instance whose shape is unknown cannot be priced.
        let shape = shape.ok_or_else(|| {
            HarnessError::Container("agent37 did not report the sandbox's resources".to_owned())
        })?;
        let minute_cost_nanos = self.prices.running_cost_nanos(shape, 1);
        meter
            .open(session, minute_cost_nanos, Utc::now())
            .await
            .map(Some)
    }

    /// The stretch a resume runs on. One this process still holds (the
    /// sandbox kept running) goes on, so `None`; otherwise a new one is held
    /// before the start. A refusal leaves a stopped sandbox stopped, and
    /// stops one still running from before a restart: nothing runs unpaid.
    pub(super) async fn fund_resume(
        &self,
        session: AgentSessionId,
        id: &InstanceId,
        instance: &Instance,
    ) -> Result<Option<FundedStretch>> {
        if self.managed.holds_stretch(session) {
            return Ok(None);
        }
        let mut stretch = match self.fund_start(session, instance.resources).await {
            Ok(stretch) => stretch,
            Err(error) => {
                if instance.status == InstanceStatus::Running
                    && stop_instance(&self.client, id, "no funding on resume").await
                {
                    self.managed.mark_session_stopped(session);
                }
                return Err(error);
            }
        };
        self.stretch_started(&mut stretch, id, Utc::now()).await;
        Ok(stretch)
    }

    /// A new shape is a new price: the stretch ends here and, when the
    /// sandbox runs on, one at the new price begins. A refusal stops it.
    pub(super) async fn reprice(
        &self,
        session: AgentSessionId,
        id: &InstanceId,
        shape: Shape,
        status: InstanceStatus,
    ) -> Result<()> {
        let Some(old) = self.managed.take_stretch(session) else {
            return Ok(());
        };
        self.end_stretch(Some(old), StopReason::Resized).await;
        if status != InstanceStatus::Running {
            return Ok(());
        }
        match self.fund_start(session, Some(shape)).await {
            Ok(mut fresh) => {
                self.stretch_started(&mut fresh, id, Utc::now()).await;
                self.managed.attach_stretch(session, fresh);
                Ok(())
            }
            Err(error) => {
                if stop_instance(&self.client, id, "no funding after resize").await {
                    self.managed.mark_session_stopped(session);
                }
                Err(error)
            }
        }
    }

    /// Record that the provider was asked to start `stretch`'s instance.
    pub(super) async fn stretch_started(
        &self,
        stretch: &mut Option<FundedStretch>,
        id: &InstanceId,
        asked_at: chrono::DateTime<Utc>,
    ) {
        if let (Some(meter), Some(stretch)) = (self.managed.meter.get(), stretch.as_mut()) {
            meter.started(stretch, id.as_str(), asked_at).await;
        }
    }

    /// End and settle a stretch, if there is one.
    pub(super) async fn end_stretch(&self, stretch: Option<FundedStretch>, reason: StopReason) {
        end_stretch_in(&self.managed, stretch, reason).await;
    }
}

/// End and settle `stretch` now, if there is one and billing is on.
pub(super) async fn end_stretch_in(
    managed: &Agent37ManagerState,
    stretch: Option<FundedStretch>,
    reason: StopReason,
) {
    if let (Some(meter), Some(stretch)) = (managed.meter.get(), stretch) {
        meter.stop(&stretch, Utc::now(), reason).await;
    }
}

/// The billing loop: one round every [`ALIVE_EVERY`], a reconcile pass every
/// [`RECONCILE_EVERY`], each its own span.
async fn meter_sandboxes(manager: Agent37ContainerManager) {
    // The first round waits a beat; the first reconcile runs at once, so a
    // restart closes what the last process left without waiting.
    let mut rounds =
        tokio::time::interval_at(tokio::time::Instant::now() + ALIVE_EVERY, ALIVE_EVERY);
    rounds.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut reconciles = tokio::time::interval(RECONCILE_EVERY);
    reconciles.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut suspects = HashSet::new();
    loop {
        tokio::select! {
            biased;
            () = manager.managed.shutdown.cancelled() => return,
            _ = rounds.tick() => {
                meter_round(&manager)
                    .instrument(tracing::info_span!("agent37.sandbox_billing.round", running = tracing::field::Empty, extended = tracing::field::Empty))
                    .await;
            }
            _ = reconciles.tick() => {
                suspects = reconcile_round(&manager, &suspects)
                    .instrument(tracing::info_span!("agent37.sandbox_billing.reconcile", unfunded = tracing::field::Empty))
                    .await;
            }
        }
    }
}

/// One billing round over the instances this process runs.
pub(super) async fn meter_round(manager: &Agent37ContainerManager) {
    let managed = &manager.managed;
    let Some(meter) = managed.meter.get() else {
        return;
    };
    let now = Utc::now();
    let mut alive = Vec::new();
    let mut due = Vec::new();
    for entry in &managed.directory {
        let (session, record) = (*entry.key(), entry.value());
        if record.running_since.is_none() {
            continue;
        }
        match record.stretch {
            Some(stretch) => {
                alive.push(stretch.run_id);
                if stretch.extension_due(now) {
                    due.push((session, record.id.clone(), stretch));
                }
            }
            // Running, attached here, and nothing paying for it.
            None if managed.containers.session_of(&record.id).is_some() => {
                tracing::error!(
                    alert = "sandbox_running_unfunded",
                    instance_id = %record.id,
                    %session,
                    "an agent37 sandbox runs with no open funding"
                );
            }
            None => {}
        }
    }
    let span = tracing::Span::current();
    span.record("running", alive.len());
    span.record("extended", due.len());
    meter.alive(&alive, now).await;
    for (session, id, stretch) in due {
        extend_or_stop(manager, meter, session, &id, stretch).await;
    }
}

/// Hold the next slice of a running stretch, or stop the instance when it
/// cannot be paid for.
async fn extend_or_stop(
    manager: &Agent37ContainerManager,
    meter: &SandboxMeter,
    session: AgentSessionId,
    id: &InstanceId,
    mut stretch: FundedStretch,
) {
    let managed = &manager.managed;
    let now = Utc::now();
    match meter.extend(&mut stretch).await {
        Ok(()) => {
            // Written back only onto the same stretch: a stop that raced
            // this extension has already taken and settled it.
            if let Some(mut record) = managed.directory.get_mut(&session)
                && record
                    .stretch
                    .is_some_and(|held| held.run_id == stretch.run_id)
            {
                record.stretch = Some(stretch);
            }
        }
        // One message holds a bounded number of slices: settle this stretch
        // and go on in a new one, or stop when that is refused.
        Err(SandboxFundingError::StretchFull) => {
            let Some(old) = managed.take_stretch(session) else {
                return;
            };
            meter.stop(&old, now, StopReason::Rotated).await;
            match meter.open(session, old.minute_cost_nanos, now).await {
                Ok(mut fresh) => {
                    meter.started(&mut fresh, id.as_str(), now).await;
                    managed.attach_stretch(session, Some(fresh));
                }
                Err(error) => {
                    tracing::warn!(error = ?error, %session, "sandbox stretch not renewed; stopping");
                    stop_unfunded(manager, session, id, None).await;
                }
            }
        }
        // The platform or database could not answer: try again next round
        // while held time is left, and stop once it runs out.
        Err(SandboxFundingError::Internal(error)) if now < stretch.funded_until() => {
            tracing::warn!(error = ?error, %session, "sandbox slice not held yet; trying again");
        }
        Err(error) => {
            tracing::warn!(error = ?error, %session, instance_id = %id, "no credit for more sandbox time; stopping it, its work kept");
            stop_unfunded(manager, session, id, managed.take_stretch(session)).await;
        }
    }
}

/// Stop (never delete) an instance nothing will pay for, and settle what
/// paid for it so far. The owner's next prompt is refused with the add
/// credits message when resume finds no credit.
async fn stop_unfunded(
    manager: &Agent37ContainerManager,
    session: AgentSessionId,
    id: &InstanceId,
    stretch: Option<FundedStretch>,
) {
    let managed = &manager.managed;
    // Out of the idle reaper's hands first, so it cannot stop it twice.
    managed.containers.remove(id);
    let saved = probe_work(managed, &manager.client, id).await;
    if stop_instance(&manager.client, id, "no credit for sandbox time").await {
        managed.mark_session_stopped(session);
        record_work_in(managed, stretch.as_ref(), saved).await;
        end_stretch_in(managed, stretch, StopReason::OutOfCredit).await;
        return;
    }
    // Still running: keep the stretch, and let the reaper try the stop.
    managed.attach_stretch(session, stretch);
    managed.containers.register(id.clone(), session);
    managed.containers.restore_failed_stop(
        id.clone(),
        std::time::Instant::now(),
        managed.idle_timeout(),
    );
}

/// The reconcile pass: close what lost harnesses left, then stop any of our
/// running instances that no open stretch pays for.
///
/// An instance is stopped only when it was unpaid on the last pass too
/// (`suspects`): a resume closes a leftover stretch a moment before it opens
/// the next, and one pass could land in between. Returns this pass's
/// suspects.
async fn reconcile_round(
    manager: &Agent37ContainerManager,
    suspects: &HashSet<AgentSessionId>,
) -> HashSet<AgentSessionId> {
    let mut seen = HashSet::new();
    let Some(meter) = manager.managed.meter.get() else {
        return seen;
    };
    let instances = Agent37Instances { manager };
    meter.reconcile(Utc::now(), &instances).await;

    let listed = match manager.client.list().await {
        Ok(listed) => listed,
        Err(error) => {
            tracing::warn!(error = ?error, "agent37 instances unreadable; unfunded check skipped");
            return seen;
        }
    };
    let running: Vec<(AgentSessionId, InstanceId)> = listed
        .iter()
        .filter(|instance| manager.is_ours(instance) && instance.status == InstanceStatus::Running)
        .filter_map(|instance| {
            let session = instance
                .metadata_str(SESSION_LABEL)
                .and_then(|label| AgentSessionId::from_str(label).ok())?;
            Some((session, instance.instance_id().ok()?))
        })
        .collect();
    let sessions: Vec<AgentSessionId> = running.iter().map(|(session, _)| *session).collect();
    let unfunded = match meter.unfunded(&sessions).await {
        Ok(unfunded) => unfunded,
        Err(error) => {
            tracing::warn!(error = ?error, "open stretches unreadable; unfunded check skipped");
            return seen;
        }
    };
    tracing::Span::current().record("unfunded", unfunded.len());
    sweep_stopped(manager, meter, &listed).await;
    for (session, id) in running {
        if !unfunded.contains(&session) {
            continue;
        }
        if !suspects.contains(&session) {
            tracing::warn!(instance_id = %id, %session, "an agent37 sandbox runs with no open funding; checking again next pass");
            seen.insert(session);
            continue;
        }
        tracing::error!(
            alert = "sandbox_running_unfunded",
            instance_id = %id,
            %session,
            "an agent37 sandbox runs with no open funding; stopping it"
        );
        if stop_instance(&manager.client, &id, "no open funding").await {
            manager.managed.mark_session_stopped(session);
        } else {
            seen.insert(session);
        }
    }
    seen
}

/// agent37 as the reconcile job sees it.
struct Agent37Instances<'a> {
    manager: &'a Agent37ContainerManager,
}

impl SandboxInstances for Agent37Instances<'_> {
    fn runs_here(&self, session: AgentSessionId) -> bool {
        self.manager.managed.holds_stretch(session)
    }

    async fn state(&self, instance_id: &str) -> Result<InstanceState> {
        let id = InstanceId::parse(instance_id).ok_or_else(|| {
            HarnessError::Container("a stored instance id is not an agent37 id".to_owned())
        })?;
        let instance = self
            .manager
            .client
            .get(&id)
            .await
            .map_err(|error| HarnessError::Container(error.to_string()))?;
        Ok(match instance {
            None => InstanceState::Gone,
            Some(instance) if instance.status == InstanceStatus::Running => InstanceState::Running,
            Some(_) => InstanceState::NotRunning,
        })
    }

    async fn stop(&self, instance_id: &str) -> bool {
        let Some(id) = InstanceId::parse(instance_id) else {
            return false;
        };
        let stopped = stop_instance(&self.manager.client, &id, "lost funding").await;
        if stopped {
            // The session must see its runtime gone, or its next prompt
            // waits on a dead socket instead of resuming.
            self.manager.managed.close_wire(&id);
        }
        stopped
    }
}

/// The stopped-disk sweep. A stopped agent37 instance still bills its disk,
/// so one idle [`crate::domain::sandbox_billing::STOPPED_DISK_IDLE_LIMIT`]
/// (owner rule, 2026-12-02: one day; it was 14) is deleted, but only when its work
/// was saved back at its last stop (`work_state.sh`: no uncommitted change,
/// no stash, every local branch pushed to its upstream). Deleting loses the
/// sandbox's disk only: the repository or code project is untouched, and the
/// session starts a fresh sandbox only by being opened again. Files outside
/// the repository folder and files git ignores are not checked, and are lost
/// on delete. One with unsaved work, or
/// whose state nobody could read, is kept and counted, with
/// `sandbox_stopped_kept` past 30 days. `AGENT37_STOPPED_DISK_DELETE=false`
/// alerts instead of deleting.
pub(super) async fn sweep_stopped(
    manager: &Agent37ContainerManager,
    meter: &SandboxMeter,
    listed: &[Instance],
) {
    if manager.is_runner() {
        sweep_stopped_runners(manager, meter, listed).await;
        return;
    }
    let now = Utc::now();
    let stopped: Vec<(StoppedSandbox, InstanceId)> = listed
        .iter()
        .filter(|instance| manager.is_ours(instance))
        // A runner is the runner manager's to delete, never this sweep's.
        .filter(|instance| instance.metadata_str(KIND_LABEL) != Some(RUNNER_KIND))
        .filter(|instance| {
            matches!(
                instance.status,
                InstanceStatus::Stopped | InstanceStatus::Sleeping
            )
        })
        .filter_map(|instance| {
            let session = instance
                .metadata_str(SESSION_LABEL)
                .and_then(|label| AgentSessionId::from_str(label).ok())?;
            // A sandbox this process runs on a stretch is in use.
            if manager.managed.holds_stretch(session) {
                return None;
            }
            let created = instance
                .created
                .and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0));
            Some((
                StoppedSandbox { session, created },
                instance.instance_id().ok()?,
            ))
        })
        .collect();
    if stopped.is_empty() {
        return;
    }
    let sandboxes: Vec<StoppedSandbox> = stopped.iter().map(|(sandbox, _)| *sandbox).collect();
    let verdicts = match meter.judge_stopped(&sandboxes, now).await {
        Ok(verdicts) => verdicts,
        Err(error) => {
            tracing::warn!(error = ?error, "stopped sandboxes not judged; none deleted");
            return;
        }
    };

    let mut kept_idle_days = Vec::new();
    let mut deleted = 0_u32;
    for ((sandbox, id), (_, verdict)) in stopped.iter().zip(verdicts) {
        match verdict {
            StoppedVerdict::Unsaved { idle, alert } => {
                let days = idle.as_secs() / SECONDS_PER_DAY;
                kept_idle_days.push(days);
                if alert {
                    tracing::warn!(
                        alert = "sandbox_stopped_kept",
                        instance_id = %id,
                        session = %sandbox.session,
                        idle_days = days,
                        "a stopped sandbox with unsaved work has been kept past 30 days; its disk still bills"
                    );
                }
            }
            StoppedVerdict::Delete { idle } => match manager.stopped_disks {
                StoppedDiskMode::AlertOnly => {
                    tracing::warn!(
                        alert = "sandbox_stopped_idle",
                        instance_id = %id,
                        session = %sandbox.session,
                        idle_days = idle.as_secs() / SECONDS_PER_DAY,
                        "a stopped sandbox is past its idle limit; deletion is off"
                    );
                }
                StoppedDiskMode::Delete if deleted < manager.sweep.max_deletes => {
                    if delete_stopped(
                        manager,
                        meter,
                        sandbox.session,
                        id,
                        "deleted a stopped sandbox past its idle limit with its work saved; its repository or code project is kept",
                    )
                    .await
                    {
                        deleted += 1;
                    }
                }
                StoppedDiskMode::Delete => {}
            },
            StoppedVerdict::Active | StoppedVerdict::Unaged | StoppedVerdict::Young => {}
        }
    }
    tracing::info!(
        stopped = stopped.len(),
        deleted,
        kept_unsaved = kept_idle_days.len(),
        kept_idle_days = ?kept_idle_days,
        "stopped sandbox sweep"
    );
}

/// The runner manager's stopped-disk sweep: any stopped runner of its own
/// past the sweep's minimum age is deleted, whatever its work state. A runner
/// holds no work: the chat's history is the session's frame log, and the chat
/// goes on in process once its runner is gone (owner rule, 2026-12-02: a
/// sandbox bills only while someone is using it). Idle runners are deleted
/// when they go idle (`stops` module); this deletes the ones left stopped
/// before that, or by a failed delete. Only this manager's runners are
/// touched: coding sandboxes share the deployment tag and are told apart by
/// their template.
async fn sweep_stopped_runners(
    manager: &Agent37ContainerManager,
    meter: &SandboxMeter,
    listed: &[Instance],
) {
    let now = Utc::now().timestamp();
    let min_age = i64::try_from(manager.sweep.min_age.as_secs()).unwrap_or(i64::MAX);
    let mut stopped = 0_u32;
    let mut deleted = 0_u32;
    for instance in listed {
        if !manager.is_own_runner(instance)
            || !matches!(
                instance.status,
                InstanceStatus::Stopped | InstanceStatus::Sleeping
            )
        {
            continue;
        }
        let (Some(session), Ok(id)) = (
            instance
                .metadata_str(SESSION_LABEL)
                .and_then(|label| AgentSessionId::from_str(label).ok()),
            instance.instance_id(),
        ) else {
            continue;
        };
        // Too young (or unaged) to judge, or running on a stretch here.
        let old_enough = instance
            .created
            .is_some_and(|created| now.saturating_sub(created) >= min_age);
        if !old_enough || manager.managed.holds_stretch(session) {
            continue;
        }
        stopped += 1;
        match manager.stopped_disks {
            StoppedDiskMode::AlertOnly => {
                tracing::warn!(
                    alert = "sandbox_stopped_idle",
                    instance_id = %id,
                    %session,
                    "a stopped runner bills its disk; deletion is off"
                );
            }
            StoppedDiskMode::Delete if deleted < manager.sweep.max_deletes => {
                if delete_stopped(manager, meter, session, &id, "deleted a stopped runner; the chat goes on in process").await {
                    deleted += 1;
                }
            }
            StoppedDiskMode::Delete => {}
        }
    }
    tracing::info!(stopped, deleted, "stopped runner sweep");
}

/// Delete one stopped sandbox, checking first that it is still stopped and
/// that nothing opened a stretch for its session since it was judged.
async fn delete_stopped(
    manager: &Agent37ContainerManager,
    meter: &SandboxMeter,
    session: AgentSessionId,
    id: &InstanceId,
    why: &'static str,
) -> bool {
    // From these last checks to the delete, nothing may resume the session.
    let lock = manager.managed.session_lock(session);
    let held = lock.lock().await;
    match manager.client.get(id).await {
        Ok(Some(instance)) if instance.status != InstanceStatus::Running => {}
        Ok(_) => return false,
        Err(error) => {
            tracing::warn!(error = ?error, instance_id = %id, "stopped sandbox unreadable; kept");
            return false;
        }
    }
    match meter.unfunded(&[session]).await {
        Ok(idle) if idle.contains(&session) => {}
        Ok(_) => return false,
        Err(error) => {
            tracing::warn!(error = ?error, instance_id = %id, "stopped sandbox's session unreadable; kept");
            return false;
        }
    }
    if let Err(error) = manager.client.delete(id).await {
        tracing::error!(error = ?error, instance_id = %id, "stopped sandbox delete failed");
        return false;
    }
    manager.managed.directory.remove(&session);
    drop(held);
    manager.managed.release_session_lock(session, &lock);
    tracing::info!(instance_id = %id, %session, "{why}");
    true
}
