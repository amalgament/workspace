use std::collections::HashSet;
use std::sync::Mutex;

use chrono::TimeZone as _;

use super::*;
use crate::testing::helpers::sandbox_billing::{
    FakeSandboxBilling as FakeBilling, FakeStretch as Stretch, Refuse,
};

const SESSION: AgentSessionId = AgentSessionId::TEST_A;
const OTHER_SESSION: AgentSessionId = AgentSessionId::TEST_B;
const MINUTE_COST_NANOS: u64 = 275_800;

fn at(minute: u32, second: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 19, 12, minute, second)
        .unwrap()
}

/// Instances on a pretend provider: their states, which this process runs,
/// and which it stopped.
#[derive(Default)]
struct FakeInstances {
    running: HashSet<&'static str>,
    gone: HashSet<&'static str>,
    here: HashSet<AgentSessionId>,
    stopped: Mutex<Vec<String>>,
}

impl SandboxInstances for FakeInstances {
    fn runs_here(&self, session: AgentSessionId) -> bool {
        self.here.contains(&session)
    }

    async fn state(&self, instance_id: &str) -> Result<InstanceState, HarnessError> {
        if self.running.contains(instance_id) {
            return Ok(InstanceState::Running);
        }
        if self.gone.contains(instance_id) {
            return Ok(InstanceState::Gone);
        }
        Ok(InstanceState::NotRunning)
    }

    async fn stop(&self, instance_id: &str) -> bool {
        self.stopped.lock().unwrap().push(instance_id.to_owned());
        true
    }
}

fn meter(billing: &Arc<FakeBilling>) -> SandboxMeter {
    SandboxMeter::new(billing.clone())
}

fn running_since(run_id: Uuid, session: AgentSessionId, instance: &str, minute: u32) -> Stretch {
    Stretch {
        run_id,
        session,
        instance_id: Some(instance.to_owned()),
        started_at: Some(at(minute, 0)),
        last_alive_at: at(minute, 0),
        funded_minutes: SLICE_MINUTES,
        stop: None,
        settlements: 0,
        work_saved: None,
    }
}

/// The first slice is held before anything starts, for the session.
#[tokio::test]
async fn open_holds_the_first_slice_before_the_sandbox_starts() {
    let billing = Arc::new(FakeBilling::default());

    let stretch = meter(&billing)
        .open(SESSION, MINUTE_COST_NANOS, at(0, 0))
        .await
        .unwrap();

    let stored = billing.get(stretch.run_id);
    assert_eq!(stored.session, SESSION);
    assert_eq!(stored.funded_minutes, SLICE_MINUTES);
    assert_eq!(stored.started_at, None, "nothing billed before the start");
    assert_eq!(stretch.funded_minutes, SLICE_MINUTES);
}

/// No credit: the start is refused with the neutral out of credits answer,
/// and nothing is held.
#[tokio::test]
async fn an_owner_without_credit_is_refused_before_anything_starts() {
    let billing = Arc::new(FakeBilling::default());
    billing.refuse_open(Refuse::OutOfCredit);

    let refused = meter(&billing)
        .open(SESSION, MINUTE_COST_NANOS, at(0, 0))
        .await;

    let Err(error) = refused else {
        panic!("expected the out of credits refusal");
    };
    assert!(matches!(error, HarnessError::OutOfCredits));
    assert_eq!(
        error.to_string(),
        "You're out of credits. Add credits or turn on automatic reload to keep going."
    );
    assert!(billing.all().is_empty());
}

/// A non-billable session never runs a sandbox, as its model calls are
/// refused.
#[tokio::test]
async fn a_non_billable_session_is_refused() {
    let billing = Arc::new(FakeBilling::default());
    billing.refuse_open(Refuse::NotBillable);

    let refused = meter(&billing)
        .open(SESSION, MINUTE_COST_NANOS, at(0, 0))
        .await;

    assert!(
        matches!(refused, Err(HarnessError::Container(message)) if message.contains("not billable"))
    );
    assert!(billing.all().is_empty());
}

/// The next slice is held two minutes before the held time runs out,
/// counted from the start, and extends what is held.
#[tokio::test]
async fn the_next_slice_is_held_ahead_of_the_held_time() {
    let billing = Arc::new(FakeBilling::default());
    let meter = meter(&billing);
    let mut stretch = meter
        .open(SESSION, MINUTE_COST_NANOS, at(0, 0))
        .await
        .unwrap();
    meter.started(&mut stretch, "i-1", at(0, 30)).await;

    assert!(!stretch.extension_due(at(8, 29)));
    assert!(stretch.extension_due(at(8, 30)));

    meter.extend(&mut stretch).await.unwrap();
    assert_eq!(stretch.funded_minutes, 2 * SLICE_MINUTES);
    assert_eq!(
        billing.get(stretch.run_id).funded_minutes,
        2 * SLICE_MINUTES
    );
    assert!(!stretch.extension_due(at(18, 29)));
}

/// A stop settles the whole minutes billed since the start, once.
#[tokio::test]
async fn a_stop_settles_the_minutes_billed_since_the_start() {
    let billing = Arc::new(FakeBilling::default());
    let meter = meter(&billing);
    let mut stretch = meter
        .open(SESSION, MINUTE_COST_NANOS, at(0, 0))
        .await
        .unwrap();
    meter.started(&mut stretch, "i-1", at(0, 30)).await;
    meter.extend(&mut stretch).await.unwrap();

    meter.stop(&stretch, at(13, 10), StopReason::Idle).await;

    let stored = billing.get(stretch.run_id);
    assert_eq!(stored.stop, Some((at(13, 10), StopReason::Idle, 13)));
    assert_eq!(stored.settlements, 1);
}

/// A sandbox that never came up is our failure, and charged nothing.
#[tokio::test]
async fn a_sandbox_that_never_came_up_is_charged_nothing() {
    let billing = Arc::new(FakeBilling::default());
    let meter = meter(&billing);
    let mut stretch = meter
        .open(SESSION, MINUTE_COST_NANOS, at(0, 0))
        .await
        .unwrap();
    meter.started(&mut stretch, "i-1", at(0, 0)).await;

    meter.stop(&stretch, at(4, 0), StopReason::Failed).await;

    assert_eq!(
        billing.get(stretch.run_id).stop,
        Some((at(4, 0), StopReason::Failed, 0))
    );
}

/// After a restart the session's stretch is still open: the next start
/// closes it on now (its sandbox may have run all along) and settles it
/// once, then opens a fresh one. Stopping the old one again changes nothing.
#[tokio::test]
async fn a_restart_closes_the_leftover_stretch_once_before_opening() {
    let billing = Arc::new(FakeBilling::default());
    let leftover = Uuid::now_v7();
    billing.seed(running_since(leftover, SESSION, "i-old", 0));
    let meter = meter(&billing);

    let fresh = meter
        .open(SESSION, MINUTE_COST_NANOS, at(7, 0))
        .await
        .unwrap();

    let old = billing.get(leftover);
    assert_eq!(old.stop, Some((at(7, 0), StopReason::Replaced, 7)));
    assert_eq!(old.settlements, 1);
    assert_ne!(fresh.run_id, leftover);
    assert_eq!(billing.get(fresh.run_id).stop, None);

    // A late stop of the old stretch, from a harness that came back, is not
    // a second charge.
    billing
        .stop(leftover, at(9, 0), StopReason::Idle, 9)
        .await
        .unwrap();
    assert_eq!(
        billing.get(leftover).stop,
        Some((at(7, 0), StopReason::Replaced, 7))
    );
}

/// The reconcile job closes what a lost harness left: a stretch whose
/// sandbox still runs is stopped and billed to now; one whose sandbox is
/// gone is billed to its last heartbeat; a stopped one is settled; one this
/// process runs, or one seen lately, is left alone.
#[tokio::test]
async fn reconcile_closes_missed_stops_on_the_last_known_time() {
    let billing = Arc::new(FakeBilling::default());
    let still_running = Uuid::now_v7();
    billing.seed(running_since(still_running, SESSION, "i-running", 0));
    let gone = Uuid::now_v7();
    let mut gone_stretch = running_since(gone, OTHER_SESSION, "i-gone", 0);
    gone_stretch.last_alive_at = at(6, 0);
    billing.seed(gone_stretch);
    let unsettled = Uuid::now_v7();
    let mut stopped = running_since(
        unsettled,
        AgentSessionId::new_from_uuid(Uuid::now_v7()),
        "i-stopped",
        0,
    );
    stopped.stop = Some((at(3, 0), StopReason::Shutdown, 3));
    billing.seed(stopped);
    let here_session = AgentSessionId::new_from_uuid(Uuid::now_v7());
    let here = Uuid::now_v7();
    billing.seed(running_since(here, here_session, "i-here", 0));
    let fresh = Uuid::now_v7();
    let mut fresh_stretch = running_since(
        fresh,
        AgentSessionId::new_from_uuid(Uuid::now_v7()),
        "i-fresh",
        0,
    );
    fresh_stretch.last_alive_at = at(25, 0);
    billing.seed(fresh_stretch);
    let instances = FakeInstances {
        running: HashSet::from(["i-running", "i-here", "i-fresh"]),
        gone: HashSet::from(["i-gone"]),
        here: HashSet::from([here_session]),
        ..FakeInstances::default()
    };

    let report = meter(&billing).reconcile(at(30, 0), &instances).await;

    assert_eq!(
        report,
        ReconcileReport {
            settled: 1,
            closed: 1,
            stopped: 1,
            kept: 1,
        }
    );
    assert_eq!(
        *instances.stopped.lock().unwrap(),
        vec!["i-running".to_owned()]
    );
    assert_eq!(
        billing.get(still_running).stop,
        Some((at(30, 0), StopReason::Orphaned, 30))
    );
    assert_eq!(
        billing.get(gone).stop,
        Some((at(6, 0), StopReason::Orphaned, 6))
    );
    assert_eq!(billing.get(unsettled).settlements, 1);
    assert_eq!(billing.get(here).stop, None);
    assert_eq!(billing.get(fresh).stop, None);
}

/// Whole minutes, a started minute counting.
#[test]
fn billed_minutes_round_a_started_minute_up() {
    assert_eq!(billed_minutes(Duration::ZERO), 0);
    assert_eq!(billed_minutes(Duration::from_millis(1)), 1);
    assert_eq!(billed_minutes(Duration::from_secs(60)), 1);
    assert_eq!(billed_minutes(Duration::from_secs(61)), 2);
}

fn day(day: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, day, 12, 0, 0).unwrap()
}

fn stopped_on(session: AgentSessionId, stopped: u32, work_saved: Option<bool>) -> SessionActivity {
    SessionActivity {
        session_id: session.as_uuid(),
        open: false,
        last_active: day(stopped),
        work_saved,
    }
}

const SANDBOX: StoppedSandbox = StoppedSandbox {
    session: SESSION,
    created: None,
};

/// Owner rule 2026-12-02 (replacing 14 days): a stopped sandbox idle one
/// day whose work was saved back is deleted; an hour less is kept.
#[test]
fn a_saved_sandbox_is_deleted_after_one_idle_day() {
    let activity = stopped_on(SESSION, 1, Some(true));

    assert_eq!(
        judge_stopped(&SANDBOX, Some(&activity), day(2)),
        StoppedVerdict::Delete {
            idle: STOPPED_DISK_IDLE_LIMIT,
        }
    );
    assert_eq!(
        judge_stopped(
            &SANDBOX,
            Some(&activity),
            day(2) - chrono::Duration::hours(1)
        ),
        StoppedVerdict::Young
    );
}

/// Unsaved work, or a state nobody checked, keeps the sandbox at any age.
#[test]
fn unsaved_or_unknown_work_is_never_deleted() {
    for work_saved in [Some(false), None] {
        let activity = stopped_on(SESSION, 1, work_saved);
        assert!(
            matches!(
                judge_stopped(&SANDBOX, Some(&activity), day(20)),
                StoppedVerdict::Unsaved { alert: false, .. }
            ),
            "{work_saved:?}"
        );
    }
}

/// A sandbox kept for unsaved work alerts once it passes 30 days.
#[test]
fn a_kept_sandbox_alerts_past_thirty_days() {
    let activity = stopped_on(SESSION, 1, Some(false));
    let thirty_days_later = day(1) + chrono::Duration::days(30);

    assert!(matches!(
        judge_stopped(
            &SANDBOX,
            Some(&activity),
            thirty_days_later - chrono::Duration::seconds(1)
        ),
        StoppedVerdict::Unsaved { alert: false, .. }
    ));
    assert!(matches!(
        judge_stopped(&SANDBOX, Some(&activity), thirty_days_later),
        StoppedVerdict::Unsaved { alert: true, .. }
    ));
}

/// A session with a running stretch is in use, and a sandbox with no known
/// age is left alone.
#[test]
fn active_and_unaged_sandboxes_are_kept() {
    let mut running = stopped_on(SESSION, 1, Some(true));
    running.open = true;

    assert_eq!(
        judge_stopped(&SANDBOX, Some(&running), day(30)),
        StoppedVerdict::Active
    );
    assert_eq!(
        judge_stopped(&SANDBOX, None, day(30)),
        StoppedVerdict::Unaged
    );
}

/// A sandbox created after its session's last stretch counts from its
/// creation.
#[test]
fn idle_time_counts_from_the_later_of_creation_and_last_run() {
    let activity = stopped_on(SESSION, 1, Some(true));
    let recreated = StoppedSandbox {
        session: SESSION,
        created: Some(day(10)),
    };

    // Nine days past the last run, but only half a day past the creation.
    assert_eq!(
        judge_stopped(
            &recreated,
            Some(&activity),
            day(10) + chrono::Duration::hours(12)
        ),
        StoppedVerdict::Young
    );
}
