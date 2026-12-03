//! Paying for sandbox machine time from the owner's prepaid credits.
//!
//! A managed sandbox costs money for every minute it exists on its provider.
//! Owner decision (2026-11-19): that time comes out of the same credit bill
//! as AI, through the same platform holds and settlement
//! (`ai_billing::domain::sandbox_time`). This module is the harness's side:
//!
//! - **Before start**: [`SandboxMeter::open`] holds the first slice of a new
//!   stretch for the session's owner. A non-billable session, an owner with
//!   no credit, or a platform that cannot answer refuses the start, and no
//!   sandbox is created or started.
//! - **While running**: the provider extends the stretch one slice ahead of
//!   the time it holds ([`FundedStretch::extension_due`]) and records that it
//!   is alive. A refused extension stops the sandbox (never deletes it, so
//!   the work is kept); the owner's next prompt is refused with the add
//!   credits message.
//! - **At stop**: [`SandboxMeter::stop`] records the minutes the provider
//!   billed and settles them, never more than the slices held.
//! - **After a crash**: [`SandboxMeter::open`] first closes a stretch the
//!   session left open, and [`SandboxMeter::reconcile`] closes stretches no
//!   harness has seen for [`STALE_AFTER`], on the last time one was seen
//!   alive, stopping the sandbox if it still runs.
//!
//! Slices are [`SLICE_MINUTES`] long. A slice is a platform call, and a lost
//! harness can cost us at most the unheld time past its last slice, so ten
//! minutes keeps both small: six holds an hour for a busy sandbox, and most
//! stretches end in one, since an idle sandbox stops after five minutes.

use std::time::Duration;

use agent_session::domain::model::AgentSessionId;
use ai_billing::AiAdmissionError;
use ai_billing::domain::sandbox_time::{
    SandboxFundingError, SessionActivity, StopReason, StretchRecord,
};
use chrono::{DateTime, Utc};
use macro_uuid::Uuid;
use std::sync::Arc;

use crate::domain::error::HarnessError;

#[cfg(test)]
mod test;

/// How many minutes one prepaid slice holds.
pub const SLICE_MINUTES: u64 = 10;

/// How long before its held time runs out a stretch holds its next slice:
/// time for a slow platform answer, and for a clean stop if it is refused.
pub const EXTEND_LEAD: Duration = Duration::from_secs(2 * 60);

/// How often a running stretch is recorded alive. The reconcile job settles
/// a lost stretch on its last record, so this bounds what a crash loses.
pub const ALIVE_EVERY: Duration = Duration::from_secs(60);

/// How long a running stretch may go unseen before the reconcile job takes
/// its harness for gone. Many heartbeats, so a slow database never closes a
/// live sandbox.
pub const STALE_AFTER: Duration = Duration::from_secs(10 * 60);

/// How often the reconcile job runs.
pub const RECONCILE_EVERY: Duration = Duration::from_secs(5 * 60);

/// The most stretches one reconcile pass closes. The rest wait a pass.
pub const RECONCILE_BATCH: u16 = 50;

/// How long a stopped coding sandbox whose work was saved may sit idle
/// before it is deleted. A stopped agent37 instance still bills its disk, so
/// without this the cost has no end. Owner decision, 2026-11-19: 14 days;
/// replaced 2026-12-02 (a sandbox bills only while someone is using it): one
/// day, long enough that a session picked up again the same day resumes its
/// sandbox. Unsaved work is still never deleted. Runners are not judged by
/// this: they are deleted when they go idle.
pub const STOPPED_DISK_IDLE_LIMIT: Duration = Duration::from_secs(24 * 60 * 60);

/// A stopped sandbox kept for unsaved work is never deleted, so its disk
/// cost has no cap. Past this age each pass raises `sandbox_stopped_kept`
/// so the owner can decide.
pub const STOPPED_KEPT_ALERT_AFTER: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// What the stopped-disk sweep does with a sandbox it would delete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoppedDiskMode {
    /// Delete it (owner decision, 2026-11-19).
    Delete,
    /// Only log and alert, deleting nothing: the configured fallback.
    AlertOnly,
}

/// One stopped sandbox the sweep looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoppedSandbox {
    /// Its session.
    pub session: AgentSessionId,
    /// When the provider created it, if it said.
    pub created: Option<DateTime<Utc>>,
}

/// What the sweep does with one stopped sandbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoppedVerdict {
    /// Its session has a running stretch: in use, never touched.
    Active,
    /// Its age is unknown: kept.
    Unaged,
    /// Idle less than [`STOPPED_DISK_IDLE_LIMIT`]: kept.
    Young,
    /// Idle long enough, but its work was not saved back, or nobody could
    /// tell: kept, whatever its age. `alert` past
    /// [`STOPPED_KEPT_ALERT_AFTER`].
    Unsaved {
        /// How long it has been idle.
        idle: Duration,
        /// Whether it is old enough to alert on.
        alert: bool,
    },
    /// Idle long enough with its work saved back: deleted.
    Delete {
        /// How long it has been idle.
        idle: Duration,
    },
}

/// Judge one stopped sandbox from its session's latest stretch. Deleting
/// loses only the sandbox's disk; the repository or code project it worked
/// on is untouched, and work is deleted only when it was saved back.
#[must_use]
pub fn judge_stopped(
    sandbox: &StoppedSandbox,
    activity: Option<&SessionActivity>,
    now: DateTime<Utc>,
) -> StoppedVerdict {
    if activity.is_some_and(|activity| activity.open) {
        return StoppedVerdict::Active;
    }
    let last_active = match (
        sandbox.created,
        activity.map(|activity| activity.last_active),
    ) {
        (Some(created), Some(active)) => created.max(active),
        (Some(at), None) | (None, Some(at)) => at,
        (None, None) => return StoppedVerdict::Unaged,
    };
    let idle = (now - last_active).to_std().unwrap_or(Duration::ZERO);
    if idle < STOPPED_DISK_IDLE_LIMIT {
        return StoppedVerdict::Young;
    }
    // Saved only on a positive check at the last stop. Unknown is unsaved.
    if activity.and_then(|activity| activity.work_saved) == Some(true) {
        return StoppedVerdict::Delete { idle };
    }
    StoppedVerdict::Unsaved {
        idle,
        alert: idle >= STOPPED_KEPT_ALERT_AFTER,
    }
}

/// The minutes a provider billing whole minutes bills for `elapsed`: a
/// started minute counts. Zero time is zero minutes.
#[must_use]
pub fn billed_minutes(elapsed: Duration) -> u64 {
    let seconds = elapsed.as_secs() + u64::from(elapsed.subsec_nanos() > 0);
    seconds.div_ceil(60)
}

/// Where stretches and their slices are held and settled. Implemented over
/// the platform credit bridge in the service composition, which also reads
/// each session's owner and billing.
///
/// `async_trait`: the provider holds it as `Arc<dyn SandboxBilling>`.
#[async_trait::async_trait]
pub trait SandboxBilling: Send + Sync + 'static {
    /// Open stretch `run_id` for `session`'s owner and hold its first slice.
    /// Refuses a non-billable session ([`SandboxFundingError::NotBillable`])
    /// and an owner with no credit, storing nothing.
    async fn open(
        &self,
        session: AgentSessionId,
        run_id: Uuid,
        minute_cost_nanos: u64,
        slice_minutes: u64,
        at: DateTime<Utc>,
    ) -> Result<(), SandboxFundingError>;

    /// Record that the provider was asked to start the sandbox, and which.
    async fn started(
        &self,
        run_id: Uuid,
        instance_id: &str,
        at: DateTime<Utc>,
    ) -> Result<(), SandboxFundingError>;

    /// Hold one more slice.
    async fn extend(&self, run_id: Uuid, slice_minutes: u64) -> Result<(), SandboxFundingError>;

    /// Record that these stretches' sandboxes were running at `at`.
    async fn alive(&self, run_ids: &[Uuid], at: DateTime<Utc>) -> Result<(), SandboxFundingError>;

    /// Record a stop and the minutes billed. The first stop wins.
    async fn stop(
        &self,
        run_id: Uuid,
        at: DateTime<Utc>,
        reason: StopReason,
        billed_minutes: u64,
    ) -> Result<(), SandboxFundingError>;

    /// Settle a stopped stretch once, returning the charge in minor units.
    async fn settle(&self, run_id: Uuid) -> Result<u64, SandboxFundingError>;

    /// The stretch `session` has open, if any.
    async fn open_stretch(
        &self,
        session: AgentSessionId,
    ) -> Result<Option<StretchRecord>, SandboxFundingError>;

    /// Unsettled stretches: stopped ones, and running ones unseen since
    /// `alive_before`. At most `limit`, oldest heartbeat first.
    async fn unsettled(
        &self,
        alive_before: DateTime<Utc>,
        limit: u16,
    ) -> Result<Vec<StretchRecord>, SandboxFundingError>;

    /// Record whether the stretch's work was saved back when it stopped.
    async fn record_work(&self, run_id: Uuid, saved: bool) -> Result<(), SandboxFundingError>;

    /// The latest stretch of each of `sessions` that has one.
    async fn session_activity(
        &self,
        sessions: &[AgentSessionId],
    ) -> Result<Vec<SessionActivity>, SandboxFundingError>;
}

/// One funded stretch, as the process running its sandbox tracks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FundedStretch {
    /// The stretch's run id.
    pub run_id: Uuid,
    /// When its first slice was held.
    pub opened_at: DateTime<Utc>,
    /// When the provider was asked to start the sandbox.
    pub started_at: Option<DateTime<Utc>>,
    /// The minutes its slices hold.
    pub funded_minutes: u64,
    /// What one minute of the sandbox costs us, in nano-dollars.
    pub minute_cost_nanos: u64,
}

impl FundedStretch {
    /// When the held time runs out, counted from the start (or the open,
    /// before one).
    #[must_use]
    pub fn funded_until(&self) -> DateTime<Utc> {
        let held = i64::try_from(self.funded_minutes)
            .ok()
            .and_then(chrono::Duration::try_minutes)
            .unwrap_or(chrono::Duration::MAX);
        self.started_at
            .unwrap_or(self.opened_at)
            .checked_add_signed(held)
            .unwrap_or(DateTime::<Utc>::MAX_UTC)
    }

    /// Whether the next slice should be held now.
    #[must_use]
    pub fn extension_due(&self, now: DateTime<Utc>) -> bool {
        let lead = chrono::Duration::from_std(EXTEND_LEAD).unwrap_or(chrono::Duration::zero());
        now.checked_add_signed(lead)
            .is_none_or(|soon| soon >= self.funded_until())
    }

    /// The minutes the provider bills if the sandbox stops at `at`. Nothing
    /// before it was started.
    #[must_use]
    pub fn billed_minutes(&self, at: DateTime<Utc>) -> u64 {
        minutes_between(self.started_at, at)
    }
}

/// The minutes billed between a start (none: nothing billed) and `end`.
fn minutes_between(started_at: Option<DateTime<Utc>>, end: DateTime<Utc>) -> u64 {
    let Some(started_at) = started_at else {
        return 0;
    };
    billed_minutes((end - started_at).to_std().unwrap_or(Duration::ZERO))
}

/// What the reconcile job asks the sandbox provider.
pub trait SandboxInstances: Send + Sync {
    /// Whether this process runs `session`'s sandbox now, so its stretch is
    /// alive whatever its heartbeat says.
    fn runs_here(&self, session: AgentSessionId) -> bool;

    /// The state of an instance on the provider.
    fn state(
        &self,
        instance_id: &str,
    ) -> impl Future<Output = Result<InstanceState, HarnessError>> + Send;

    /// Stop (never delete) an instance; whether it stopped.
    fn stop(&self, instance_id: &str) -> impl Future<Output = bool> + Send;
}

/// An instance's state, as far as billing cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceState {
    /// It runs, and bills its machine time.
    Running,
    /// It exists but does not run.
    NotRunning,
    /// The provider no longer has it.
    Gone,
}

/// What one reconcile pass did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReconcileReport {
    /// Stopped stretches settled now.
    pub settled: usize,
    /// Lost stretches closed on their last heartbeat.
    pub closed: usize,
    /// Lost stretches whose sandbox still ran and was stopped.
    pub stopped: usize,
    /// Left for the next pass: run here, unreadable, or failed.
    pub kept: usize,
}

/// The harness's sandbox billing: opening, extending, stopping and
/// reconciling stretches through [`SandboxBilling`].
#[derive(Clone)]
pub struct SandboxMeter {
    billing: Arc<dyn SandboxBilling>,
}

impl SandboxMeter {
    /// A meter over `billing`.
    #[must_use]
    pub fn new(billing: Arc<dyn SandboxBilling>) -> Self {
        Self { billing }
    }

    /// Hold the first slice of a new stretch before a sandbox starts. A
    /// stretch the session left open (a restart, a lost replica) is closed
    /// first, on now: its sandbox may have run all along, and the charge is
    /// bounded by what it held.
    #[tracing::instrument(
        name = "sandbox_billing.open",
        err,
        skip(self),
        fields(run_id = tracing::field::Empty)
    )]
    pub async fn open(
        &self,
        session: AgentSessionId,
        minute_cost_nanos: u64,
        now: DateTime<Utc>,
    ) -> Result<FundedStretch, HarnessError> {
        let leftover = self.billing.open_stretch(session).await.map_err(refusal)?;
        if let Some(leftover) = leftover {
            self.close_record(&leftover, now, StopReason::Replaced)
                .await;
        }
        let run_id = Uuid::now_v7();
        tracing::Span::current().record("run_id", tracing::field::display(run_id));
        self.billing
            .open(session, run_id, minute_cost_nanos, SLICE_MINUTES, now)
            .await
            .map_err(refusal)?;
        Ok(FundedStretch {
            run_id,
            opened_at: now,
            started_at: None,
            funded_minutes: SLICE_MINUTES,
            minute_cost_nanos,
        })
    }

    /// Mark the stretch started at `now`, just before the provider is asked
    /// to create or start the sandbox. The in-memory start is kept even if
    /// the record fails; reconcile then settles on the open time.
    pub async fn started(
        &self,
        stretch: &mut FundedStretch,
        instance_id: &str,
        now: DateTime<Utc>,
    ) {
        if stretch.started_at.is_none() {
            stretch.started_at = Some(now);
        }
        if let Err(error) = self.billing.started(stretch.run_id, instance_id, now).await {
            tracing::error!(error = ?error, run_id = %stretch.run_id, "sandbox start not recorded");
        }
    }

    /// Hold the next slice. A refusal is the caller's cue to stop the
    /// sandbox; [`SandboxFundingError::StretchFull`] to rotate the stretch.
    #[tracing::instrument(name = "sandbox_billing.extend", err, skip(self), fields(run_id = %stretch.run_id))]
    pub async fn extend(&self, stretch: &mut FundedStretch) -> Result<(), SandboxFundingError> {
        self.billing.extend(stretch.run_id, SLICE_MINUTES).await?;
        stretch.funded_minutes += SLICE_MINUTES;
        Ok(())
    }

    /// Record running stretches alive. A failure is logged; the next beat
    /// tries again, and [`STALE_AFTER`] spans many beats.
    pub async fn alive(&self, run_ids: &[Uuid], now: DateTime<Utc>) {
        if let Err(error) = self.billing.alive(run_ids, now).await {
            tracing::warn!(error = ?error, stretches = run_ids.len(), "sandbox heartbeat not recorded");
        }
    }

    /// The sessions among `sessions` with no open stretch: sandboxes that
    /// run with nothing paying for them.
    pub async fn unfunded(
        &self,
        sessions: &[AgentSessionId],
    ) -> Result<Vec<AgentSessionId>, SandboxFundingError> {
        let activity = self.billing.session_activity(sessions).await?;
        Ok(sessions
            .iter()
            .filter(|session| {
                !activity
                    .iter()
                    .any(|activity| activity.open && activity.session_id == session.as_uuid())
            })
            .copied()
            .collect())
    }

    /// Judge stopped sandboxes for the stopped-disk sweep
    /// ([`judge_stopped`]), each against its session's latest stretch.
    pub async fn judge_stopped(
        &self,
        stopped: &[StoppedSandbox],
        now: DateTime<Utc>,
    ) -> Result<Vec<(StoppedSandbox, StoppedVerdict)>, SandboxFundingError> {
        let sessions: Vec<AgentSessionId> = stopped.iter().map(|sandbox| sandbox.session).collect();
        let activity = self.billing.session_activity(&sessions).await?;
        Ok(stopped
            .iter()
            .map(|sandbox| {
                let latest = activity
                    .iter()
                    .find(|activity| activity.session_id == sandbox.session.as_uuid());
                (*sandbox, judge_stopped(sandbox, latest, now))
            })
            .collect())
    }

    /// Record whether a stretch's work was saved back. A failure is logged;
    /// the sweep then reads the work as unsaved and keeps the sandbox.
    pub async fn record_work(&self, run_id: Uuid, saved: bool) {
        if let Err(error) = self.billing.record_work(run_id, saved).await {
            tracing::warn!(error = ?error, %run_id, "sandbox work state not recorded");
        }
    }

    /// End a stretch at `now` and settle it. A sandbox that never came up is
    /// charged nothing. A settlement that fails is retried by reconcile.
    #[tracing::instrument(
        name = "sandbox_billing.stop",
        skip(self),
        fields(run_id = %stretch.run_id, billed_minutes = tracing::field::Empty)
    )]
    pub async fn stop(&self, stretch: &FundedStretch, now: DateTime<Utc>, reason: StopReason) {
        let billed = match reason {
            StopReason::Failed => 0,
            _ => stretch.billed_minutes(now),
        };
        tracing::Span::current().record("billed_minutes", billed);
        self.finish(stretch.run_id, now, reason, billed).await;
    }

    /// One reconcile pass: settle stopped stretches whose settlement was
    /// missed, and close running ones no harness has seen for
    /// [`STALE_AFTER`]. A lost stretch whose sandbox still runs is a sandbox
    /// running with no funding: it is stopped and alerted on.
    #[tracing::instrument(
        name = "sandbox_billing.reconcile",
        skip_all,
        fields(settled = tracing::field::Empty, closed = tracing::field::Empty, stopped = tracing::field::Empty, kept = tracing::field::Empty)
    )]
    pub async fn reconcile<Instances: SandboxInstances>(
        &self,
        now: DateTime<Utc>,
        instances: &Instances,
    ) -> ReconcileReport {
        let mut report = ReconcileReport::default();
        let stale = chrono::Duration::from_std(STALE_AFTER).unwrap_or(chrono::Duration::zero());
        let stretches = match self.billing.unsettled(now - stale, RECONCILE_BATCH).await {
            Ok(stretches) => stretches,
            Err(error) => {
                tracing::warn!(error = ?error, "sandbox reconcile could not list stretches");
                return report;
            }
        };
        for stretch in stretches {
            if stretch.stopped_at.is_some() {
                match self.billing.settle(stretch.run_id).await {
                    Ok(_) => report.settled += 1,
                    Err(error) => {
                        tracing::warn!(error = ?error, run_id = %stretch.run_id, "sandbox stretch settlement retried later");
                        report.kept += 1;
                    }
                }
                continue;
            }
            let session = AgentSessionId::new_from_uuid(stretch.session_id);
            if instances.runs_here(session) {
                report.kept += 1;
                continue;
            }
            match self.reconcile_lost(&stretch, now, instances).await {
                Some(LostOutcome::Stopped) => report.stopped += 1,
                Some(LostOutcome::Closed) => report.closed += 1,
                None => report.kept += 1,
            }
        }
        let span = tracing::Span::current();
        span.record("settled", report.settled);
        span.record("closed", report.closed);
        span.record("stopped", report.stopped);
        span.record("kept", report.kept);
        report
    }

    /// Close one lost stretch. Its sandbox, if it still runs, is stopped and
    /// billed to now; otherwise it is billed to its last heartbeat, which is
    /// the only stop time we have (agent37 reports no stop time).
    async fn reconcile_lost<Instances: SandboxInstances>(
        &self,
        stretch: &StretchRecord,
        now: DateTime<Utc>,
        instances: &Instances,
    ) -> Option<LostOutcome> {
        let state = match &stretch.instance_id {
            None => InstanceState::Gone,
            Some(instance) => match instances.state(instance).await {
                Ok(state) => state,
                Err(error) => {
                    tracing::warn!(error = ?error, run_id = %stretch.run_id, "lost sandbox stretch unreadable; kept");
                    return None;
                }
            },
        };
        let (end, outcome) = match (state, &stretch.instance_id) {
            (InstanceState::Running, Some(instance)) => {
                tracing::error!(
                    alert = "sandbox_running_unfunded",
                    run_id = %stretch.run_id,
                    instance_id = %instance,
                    "a sandbox runs with no harness holding its funding; stopping it"
                );
                if !instances.stop(instance).await {
                    return None;
                }
                (now, LostOutcome::Stopped)
            }
            _ => (stretch.last_alive_at, LostOutcome::Closed),
        };
        let billed = minutes_between(stretch.started_at, end);
        self.finish(stretch.run_id, end, StopReason::Orphaned, billed)
            .await
            .then_some(outcome)
    }

    /// Close a stretch found open from an earlier process, billed to `now`.
    async fn close_record(&self, stretch: &StretchRecord, now: DateTime<Utc>, reason: StopReason) {
        let billed = minutes_between(stretch.started_at, now);
        self.finish(stretch.run_id, now, reason, billed).await;
    }

    /// Record the stop, then settle. True when both went through.
    async fn finish(
        &self,
        run_id: Uuid,
        at: DateTime<Utc>,
        reason: StopReason,
        billed: u64,
    ) -> bool {
        if let Err(error) = self.billing.stop(run_id, at, reason, billed).await {
            tracing::error!(error = ?error, %run_id, "sandbox stop not recorded; reconcile closes it");
            return false;
        }
        match self.billing.settle(run_id).await {
            Ok(charged_minor) => {
                tracing::info!(%run_id, billed_minutes = billed, charged_minor, "sandbox time settled");
                true
            }
            Err(error) => {
                tracing::warn!(error = ?error, %run_id, "sandbox settlement retried by reconcile");
                false
            }
        }
    }
}

enum LostOutcome {
    Stopped,
    Closed,
}

/// The harness error a refused open becomes. No credit reads as
/// [`HarnessError::OutOfCredits`], which names no price.
#[must_use]
pub fn refusal(error: SandboxFundingError) -> HarnessError {
    match error {
        SandboxFundingError::NotBillable => HarnessError::Container(
            "this session is not billable, so it cannot run a sandbox".to_owned(),
        ),
        SandboxFundingError::OutOfCredit => HarnessError::OutOfCredits,
        SandboxFundingError::StretchFull
        | SandboxFundingError::Stopped
        | SandboxFundingError::Internal(_) => {
            tracing::warn!(error = ?error, "sandbox funding unavailable; refusing the start");
            HarnessError::Admission(AiAdmissionError::Unavailable)
        }
    }
}
