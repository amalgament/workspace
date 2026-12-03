use agent_session::domain::model::SandboxSize;
use serde_json::json;

use super::*;

mod work_state;
use crate::domain::model::{AgentKind, SpawnContainer};
use crate::domain::pending::PendingCommands;
use crate::domain::ports::ContainerManager;
use crate::outbound::agent37::fake::{FakeAgent37, TEST_DEPLOYMENT, tagged};
use crate::outbound::agent37::types::{Agent37Settings, RawAgent37Settings};
use crate::testing::helpers::egress::test_egress;
use crate::testing::helpers::sandbox_billing::{FakeSandboxBilling, FakeStretch, Refuse};

const SESSION: AgentSessionId = AgentSessionId::TEST_A;

fn billed(fake: &FakeAgent37, billing: &Arc<FakeSandboxBilling>) -> Agent37ContainerManager {
    metered(
        Agent37ContainerManager::new(&fake.settings(), PendingCommands::new())
            .expect("the manager should build"),
        billing,
    )
}

/// Billing on without the background loop, so each test drives its rounds.
fn metered(
    manager: Agent37ContainerManager,
    billing: &Arc<FakeSandboxBilling>,
) -> Agent37ContainerManager {
    let meter = SandboxMeter::new(billing.clone());
    assert!(manager.managed.meter.set(meter).is_ok());
    manager
}

fn spawn_command() -> SpawnContainer {
    SpawnContainer {
        session_id: SESSION,
        kind: AgentKind::SandboxedCoder,
        size: SandboxSize::Small,
        egress: test_egress(),
    }
}

fn only_id(fake: &FakeAgent37) -> String {
    let ids = fake.ids();
    assert_eq!(ids.len(), 1, "expected exactly one instance, got {ids:?}");
    ids[0].clone()
}

/// No credit: the spawn is refused as out of credits before any instance
/// exists.
#[tokio::test]
async fn an_owner_without_credit_gets_no_sandbox() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    billing.refuse_open(Refuse::OutOfCredit);

    let refused = billed(&fake, &billing).spawn(spawn_command()).await;

    assert!(matches!(refused, Err(HarnessError::OutOfCredits)));
    assert!(fake.creates().is_empty(), "nothing was created");
}

/// A non-billable session gets no sandbox, as its model calls get no model.
#[tokio::test]
async fn a_non_billable_session_gets_no_sandbox() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    billing.refuse_open(Refuse::NotBillable);

    let refused = billed(&fake, &billing).spawn(spawn_command()).await;

    assert!(matches!(refused, Err(HarnessError::Container(_))));
    assert!(fake.creates().is_empty(), "nothing was created");
}

/// A spawn runs on a stretch held before the create and started on the
/// instance; deleting the session settles it once.
#[tokio::test]
async fn a_sandbox_runs_on_a_stretch_its_end_settles() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    let manager = billed(&fake, &billing);

    let _attachment = manager.spawn(spawn_command()).await.expect("spawn");

    let id = only_id(&fake);
    let stretches = billing.all();
    assert_eq!(stretches.len(), 1);
    let stretch = &stretches[0];
    assert_eq!(stretch.session, SESSION);
    assert_eq!(stretch.instance_id.as_deref(), Some(id.as_str()));
    assert!(stretch.started_at.is_some());

    manager.teardown(SESSION).await.expect("teardown");

    let ended = billing.get(stretch.run_id);
    assert_eq!(
        ended.stop.map(|(_, reason, _)| reason),
        Some(StopReason::Deleted)
    );
    assert_eq!(ended.settlements, 1);
}

/// When the next slice is refused, the sandbox is stopped, not deleted, so
/// its work is kept, and the stretch settles as out of credit.
#[tokio::test]
async fn a_refused_extension_stops_the_sandbox_and_keeps_it() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    let manager = billed(&fake, &billing);
    let _attachment = manager.spawn(spawn_command()).await.expect("spawn");
    let id = only_id(&fake);
    let run_id = billing.all()[0].run_id;
    billing.refuse_extend(Refuse::OutOfCredit);
    // Nine of its ten held minutes are gone, so the next slice is due.
    if let Some(mut record) = manager.managed.directory.get_mut(&SESSION)
        && let Some(stretch) = record.stretch.as_mut()
    {
        stretch.started_at = Some(Utc::now() - chrono::Duration::minutes(9));
    }

    meter_round(&manager).await;

    assert_eq!(fake.count("POST", &format!("/v1/instances/{id}/stop")), 1);
    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{id}")), 0);
    assert_eq!(fake.instances()[0]["status"], "stopped");
    let ended = billing.get(run_id);
    assert_eq!(
        ended.stop.map(|(_, reason, _)| reason),
        Some(StopReason::OutOfCredit)
    );
    assert_eq!(ended.settlements, 1);
}

/// A held extension keeps the sandbox running on more held time.
#[tokio::test]
async fn a_held_extension_keeps_the_sandbox_running() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    let manager = billed(&fake, &billing);
    let _attachment = manager.spawn(spawn_command()).await.expect("spawn");
    let id = only_id(&fake);
    let run_id = billing.all()[0].run_id;
    if let Some(mut record) = manager.managed.directory.get_mut(&SESSION)
        && let Some(stretch) = record.stretch.as_mut()
    {
        stretch.started_at = Some(Utc::now() - chrono::Duration::minutes(9));
    }

    meter_round(&manager).await;

    assert_eq!(fake.count("POST", &format!("/v1/instances/{id}/stop")), 0);
    assert_eq!(billing.get(run_id).funded_minutes, 20);
    assert_eq!(billing.get(run_id).stop, None);
}

/// After a restart, resuming the session first closes the stretch the old
/// process left open, then runs on a new one: nothing is charged twice.
#[tokio::test]
async fn resume_after_a_restart_replaces_the_leftover_stretch() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    drop(
        billed(&fake, &billing)
            .spawn(spawn_command())
            .await
            .expect("spawn"),
    );
    let leftover = billing.all()[0].run_id;

    let restarted = billed(&fake, &billing);
    let _attachment = restarted.resume(SESSION).await.expect("resume");

    let stretches = billing.all();
    assert_eq!(stretches.len(), 2);
    let old = billing.get(leftover);
    assert_eq!(
        old.stop.map(|(_, reason, _)| reason),
        Some(StopReason::Replaced)
    );
    assert_eq!(old.settlements, 1);
    assert_eq!(stretches[1].stop, None, "the new stretch runs");
}

/// Move the stretch's start back so its next slice is due now.
fn make_extension_due(manager: &Agent37ContainerManager) {
    if let Some(mut record) = manager.managed.directory.get_mut(&SESSION)
        && let Some(stretch) = record.stretch.as_mut()
    {
        stretch.started_at = Some(Utc::now() - chrono::Duration::minutes(9));
    }
}

/// A stretch at the slice limit of one message settles and goes on in a
/// new one; the sandbox keeps running.
#[tokio::test]
async fn a_full_stretch_rotates_into_a_new_one() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    let manager = billed(&fake, &billing);
    let _attachment = manager.spawn(spawn_command()).await.expect("spawn");
    let id = only_id(&fake);
    let first = billing.all()[0].run_id;
    billing.refuse_extend(Refuse::Full);
    make_extension_due(&manager);

    meter_round(&manager).await;

    assert_eq!(fake.count("POST", &format!("/v1/instances/{id}/stop")), 0);
    let rotated = billing.get(first);
    assert_eq!(
        rotated.stop.map(|(_, reason, _)| reason),
        Some(StopReason::Rotated)
    );
    assert_eq!(rotated.settlements, 1);
    let stretches = billing.all();
    assert_eq!(stretches.len(), 2);
    assert_eq!(stretches[1].stop, None);
    assert_eq!(stretches[1].instance_id.as_deref(), Some(id.as_str()));
    assert!(manager.managed.holds_stretch(SESSION));
}

/// A full stretch whose renewal is refused stops the sandbox, kept.
#[tokio::test]
async fn a_full_stretch_without_credit_to_renew_stops_the_sandbox() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    let manager = billed(&fake, &billing);
    let _attachment = manager.spawn(spawn_command()).await.expect("spawn");
    let id = only_id(&fake);
    let first = billing.all()[0].run_id;
    billing.refuse_extend(Refuse::Full);
    billing.refuse_open(Refuse::OutOfCredit);
    make_extension_due(&manager);

    meter_round(&manager).await;

    assert_eq!(fake.count("POST", &format!("/v1/instances/{id}/stop")), 1);
    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{id}")), 0);
    assert_eq!(
        billing.get(first).stop.map(|(_, reason, _)| reason),
        Some(StopReason::Rotated)
    );
    assert_eq!(billing.all().len(), 1, "no new stretch was opened");
}

/// A resize is a new price. When the new stretch is refused, the sandbox
/// is stopped, kept, and the resize answers out of credits.
#[tokio::test]
async fn a_resize_without_credit_for_the_new_price_stops_the_sandbox() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    let manager = billed(&fake, &billing);
    let _attachment = manager.spawn(spawn_command()).await.expect("spawn");
    let id = only_id(&fake);
    let first = billing.all()[0].run_id;
    billing.refuse_open(Refuse::OutOfCredit);

    let refused = manager.resize(SESSION, SandboxSize::Default).await;

    assert!(matches!(refused, Err(HarnessError::OutOfCredits)));
    assert_eq!(fake.count("POST", &format!("/v1/instances/{id}/stop")), 1);
    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{id}")), 0);
    assert_eq!(
        billing.get(first).stop.map(|(_, reason, _)| reason),
        Some(StopReason::Resized)
    );
    assert!(!manager.managed.holds_stretch(SESSION));
}

/// One of our instances running with no open stretch is only suspected on
/// the first reconcile pass, and stopped on the second.
#[tokio::test]
async fn an_unfunded_running_sandbox_is_stopped_on_the_second_pass() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    let manager = billed(&fake, &billing);
    let id = fake.seed(tagged(
        Some(SESSION.to_string().as_str()),
        Some(TEST_DEPLOYMENT),
        0,
    ));
    let stop = format!("/v1/instances/{id}/stop");

    let suspects = reconcile_round(&manager, &HashSet::new()).await;

    assert_eq!(fake.count("POST", &stop), 0, "not on the first pass");
    assert!(suspects.contains(&SESSION));

    let suspects = reconcile_round(&manager, &suspects).await;

    assert_eq!(fake.count("POST", &stop), 1);
    assert!(suspects.is_empty());
}

const DAY_SECONDS: i64 = 24 * 60 * 60;

/// A stopped instance of ours created `days_ago`, whose session last ran
/// then and stopped with its work saved, or not.
fn seed_stopped(
    fake: &FakeAgent37,
    billing: &FakeSandboxBilling,
    days_ago: i64,
    work_saved: Option<bool>,
) -> String {
    let created = Utc::now().timestamp() - days_ago * DAY_SECONDS;
    let mut fields = tagged(
        Some(SESSION.to_string().as_str()),
        Some(TEST_DEPLOYMENT),
        created,
    );
    fields["status"] = json!("stopped");
    let id = fake.seed(fields);
    let stopped_at = Utc::now() - chrono::Duration::days(days_ago);
    billing.seed(FakeStretch {
        run_id: macro_uuid::Uuid::now_v7(),
        session: SESSION,
        instance_id: Some(id.clone()),
        started_at: Some(stopped_at - chrono::Duration::minutes(5)),
        last_alive_at: stopped_at,
        funded_minutes: 10,
        stop: Some((stopped_at, StopReason::Idle, 5)),
        settlements: 1,
        work_saved,
    });
    id
}

async fn sweep(manager: &Agent37ContainerManager) {
    let listed = manager.client.list().await.expect("list");
    let meter = manager.managed.meter.get().expect("billing is on");
    sweep_stopped(manager, meter, &listed).await;
}

/// Owner rule 2026-12-02: a stopped sandbox idle a day whose work was saved
/// back is deleted.
#[tokio::test]
async fn a_saved_sandbox_idle_a_day_is_deleted() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    let manager = billed(&fake, &billing);
    let id = seed_stopped(&fake, &billing, 2, Some(true));

    sweep(&manager).await;

    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{id}")), 1);
}

/// Unsaved work, or work nobody could check, keeps the sandbox at any age.
#[tokio::test]
async fn a_sandbox_with_unsaved_work_is_kept() {
    for work_saved in [Some(false), None] {
        let fake = FakeAgent37::start().await;
        let billing = Arc::new(FakeSandboxBilling::default());
        let manager = billed(&fake, &billing);
        let id = seed_stopped(&fake, &billing, 40, work_saved);

        sweep(&manager).await;

        assert_eq!(
            fake.count("DELETE", &format!("/v1/instances/{id}")),
            0,
            "{work_saved:?}"
        );
    }
}

/// With deletion switched off the sweep only alerts.
#[tokio::test]
async fn alert_only_deletes_nothing() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    let raw = RawAgent37Settings {
        stopped_disk_delete: Some("false".to_owned()),
        ..fake.raw_settings()
    };
    let manager = metered(
        Agent37ContainerManager::new(
            &Agent37Settings::from_raw(raw).expect("valid settings"),
            PendingCommands::new(),
        )
        .expect("the manager should build"),
        &billing,
    );
    let id = seed_stopped(&fake, &billing, 15, Some(true));

    sweep(&manager).await;

    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{id}")), 0);
}

/// The work-state recipe's last line is its answer; anything else is
/// unknown, which keeps the sandbox.
#[test]
fn the_work_state_answer_is_its_last_line() {
    assert_eq!(parse_work_state("SAVED\n"), Some(true));
    assert_eq!(parse_work_state("warning: x\nUNSAVED\n\n"), Some(false));
    assert_eq!(parse_work_state("UNKNOWN\n"), None);
    assert_eq!(parse_work_state(""), None);
}

const RUNNER_TEMPLATE: &str = "amalgament-ocrunner@6";

/// A runner manager over the fake, billing on, its loops not driving.
fn runner_manager(
    fake: &FakeAgent37,
    billing: &Arc<FakeSandboxBilling>,
) -> Agent37ContainerManager {
    let settings = fake
        .settings()
        .for_runner(RUNNER_TEMPLATE)
        .expect("a runner template");
    let manager = Agent37ContainerManager::new(&settings, PendingCommands::new())
        .expect("the manager should build")
        .with_runner(
            super::super::manager::RunnerProfile::new(|| async { String::new() }),
            std::time::Duration::from_secs(600),
        );
    metered(manager, billing)
}

/// An instance of ours for `session`, booted from `template`, `status`, made
/// `age_seconds` ago.
fn seed_kind(fake: &FakeAgent37, template: &str, status: &str, age_seconds: i64) -> String {
    let mut fields = tagged(
        Some(SESSION.to_string().as_str()),
        Some(TEST_DEPLOYMENT),
        Utc::now().timestamp() - age_seconds,
    );
    fields["status"] = json!(status);
    fields["template"] = json!(template);
    fake.seed(fields)
}

/// Owner rule 2026-12-02: a sandbox bills only while someone is using it.
/// An idle runner is deleted, not stopped, and forgotten.
#[tokio::test]
async fn an_idle_runner_is_deleted_not_stopped() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    let manager = runner_manager(&fake, &billing);
    let id = seed_kind(&fake, RUNNER_TEMPLATE, "running", 3600);
    let instance = InstanceId::parse(&id).expect("a fake id parses");
    manager.managed.containers.register(instance.clone(), SESSION);

    super::super::stops::stop_reaped(&manager.client, &manager.managed, vec![instance.clone()])
        .await;

    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{id}")), 1);
    assert_eq!(fake.count("POST", &format!("/v1/instances/{id}/stop")), 0);
    assert_eq!(manager.managed.containers.session_of(&instance), None);
    assert_eq!(
        manager.managed.session_lock_count(),
        0,
        "a deleted runner's session lock is not kept"
    );
}

/// A coding sandbox still stops on idle: its session resumes it.
#[tokio::test]
async fn an_idle_coding_sandbox_is_stopped_not_deleted() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    let manager = billed(&fake, &billing);
    let id = seed_kind(&fake, "amalgament-agent@3", "running", 3600);
    let instance = InstanceId::parse(&id).expect("a fake id parses");
    manager.managed.containers.register(instance.clone(), SESSION);

    super::super::stops::stop_reaped(&manager.client, &manager.managed, vec![instance]).await;

    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{id}")), 0);
    assert_eq!(fake.count("POST", &format!("/v1/instances/{id}/stop")), 1);
}

/// The runner sweep deletes a stopped runner of its own at any revision,
/// and never a coding sandbox on the same deployment tag, a running runner,
/// or one younger than the sweep's minimum age.
#[tokio::test]
async fn the_runner_sweep_deletes_only_stopped_runners() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    let manager = runner_manager(&fake, &billing);
    let old_revision = seed_kind(&fake, "amalgament-ocrunner@4", "stopped", 2 * DAY_SECONDS);
    let coder = seed_kind(&fake, "amalgament-agent@3", "stopped", 40 * DAY_SECONDS);
    let running = seed_kind(&fake, RUNNER_TEMPLATE, "running", 2 * DAY_SECONDS);
    let young = seed_kind(&fake, RUNNER_TEMPLATE, "stopped", 5);

    sweep(&manager).await;

    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{old_revision}")), 1);
    for kept in [coder, running, young] {
        assert_eq!(fake.count("DELETE", &format!("/v1/instances/{kept}")), 0, "{kept}");
    }
}

/// The coding manager's sweep never deletes a runner, whatever its age.
#[tokio::test]
async fn the_coding_sweep_keeps_runners() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    let manager = billed(&fake, &billing);
    let runner = seed_kind(&fake, RUNNER_TEMPLATE, "stopped", 40 * DAY_SECONDS);

    sweep(&manager).await;

    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{runner}")), 0);
}

/// A command admitted after the reaper picked an idle runner keeps it: no
/// delete, no stop, and it is active again.
#[tokio::test]
async fn an_idle_runner_with_a_command_just_admitted_is_kept() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    let manager = runner_manager(&fake, &billing);
    let id = seed_kind(&fake, RUNNER_TEMPLATE, "running", 3600);
    let instance = InstanceId::parse(&id).expect("a fake id parses");
    manager.managed.containers.register(instance.clone(), SESSION);
    manager.managed.pending.admit(SESSION);

    super::super::stops::stop_reaped(&manager.client, &manager.managed, vec![instance.clone()])
        .await;

    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{id}")), 0);
    assert_eq!(fake.count("POST", &format!("/v1/instances/{id}/stop")), 0);
    assert_eq!(manager.managed.containers.session_of(&instance), Some(SESSION));
}

/// A delete agent37 refuses while the instance is still there falls back to
/// a stop; one that is gone anyway counts as deleted, with no stop.
#[tokio::test]
async fn a_failed_idle_delete_stops_unless_the_runner_is_gone() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    let manager = runner_manager(&fake, &billing);
    let kept = seed_kind(&fake, RUNNER_TEMPLATE, "running", 3600);
    let kept_id = InstanceId::parse(&kept).expect("a fake id parses");
    manager.managed.containers.register(kept_id.clone(), SESSION);
    fake.respond("delete", 500, json!({ "error": { "code": "internal" } }));

    super::super::stops::stop_reaped(&manager.client, &manager.managed, vec![kept_id]).await;

    assert_eq!(fake.count("POST", &format!("/v1/instances/{kept}/stop")), 1);

    let gone = InstanceId::parse("gone0000001").expect("an id parses");
    manager.managed.containers.register(gone.clone(), AgentSessionId::TEST_B);
    super::super::stops::stop_reaped(&manager.client, &manager.managed, vec![gone.clone()]).await;

    assert_eq!(fake.count("POST", "/v1/instances/gone0000001/stop"), 0);
    assert_eq!(manager.managed.containers.session_of(&gone), None);
}

/// New instances carry their kind, which outranks the template: a runner
/// sweep deletes a stopped instance labelled runner whatever its template,
/// never one labelled coding, and the coding sweep never deletes a runner.
#[tokio::test]
async fn the_kind_label_decides_what_each_sweep_may_delete() {
    use super::super::manager::{CODING_KIND, KIND_LABEL, RUNNER_KIND};
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    let runners = runner_manager(&fake, &billing);
    let labelled = |template: &str, kind: &str| {
        let id = seed_kind(&fake, template, "stopped", 2 * DAY_SECONDS);
        fake.set_metadata(&id, KIND_LABEL, kind);
        id
    };
    let runner = labelled("renamed-runner@1", RUNNER_KIND);
    let coding = labelled(RUNNER_TEMPLATE, CODING_KIND);

    sweep(&runners).await;

    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{runner}")), 1);
    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{coding}")), 0);

    let saved_runner = seed_stopped(&fake, &billing, 2, Some(true));
    fake.set_metadata(&saved_runner, KIND_LABEL, RUNNER_KIND);
    sweep(&billed(&fake, &billing)).await;
    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{saved_runner}")), 0);
}

/// Production builds billing before the runner profile, so the billing loop
/// runs on a clone taken before `with_runner`. That clone must still sweep
/// as the runner manager (2026-12-02: it swept as the coding manager and
/// kept every legacy runner).
#[tokio::test]
async fn a_clone_taken_before_with_runner_sweeps_as_the_runner_manager() {
    let fake = FakeAgent37::start().await;
    let billing = Arc::new(FakeSandboxBilling::default());
    let settings = fake
        .settings()
        .for_runner(RUNNER_TEMPLATE)
        .expect("a runner template");
    let manager = metered(
        Agent37ContainerManager::new(&settings, PendingCommands::new())
            .expect("the manager should build"),
        &billing,
    );
    let billing_loop_clone = manager.clone();
    let _runner = manager.with_runner(
        super::super::manager::RunnerProfile::new(|| async { String::new() }),
        std::time::Duration::from_secs(600),
    );
    let legacy = seed_kind(&fake, RUNNER_TEMPLATE, "stopped", 2 * DAY_SECONDS);

    sweep(&billing_loop_clone).await;

    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{legacy}")), 1);
}
