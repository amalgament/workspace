use std::time::Duration;

use agent_session::domain::model::{AgentSessionId, SandboxSize};
use serde_json::{Value, json};

use super::*;
use crate::domain::error::Result;
use crate::domain::model::{AgentKind, EGRESS_URL_VARIABLE, SpawnContainer};
use crate::domain::pending::PendingCommands;
use crate::domain::ports::ContainerManager;
use crate::domain::sandbox_sweep::LiveSessions;
use crate::outbound::agent37::fake::{FakeAgent37, TEST_DEPLOYMENT, tagged};
use crate::outbound::agent37::sizing::shape_for_size;
use crate::outbound::agent37::types::{InstanceType, SweepLimits};
use crate::testing::helpers::egress::test_egress;

const SESSION: AgentSessionId = AgentSessionId::TEST_A;

/// A manager whose pool keeps `depth`. Built with the pool off and switched
/// on here, so no background round races the test.
fn pooled_manager(fake: &FakeAgent37, depth: PoolDepth) -> Agent37ContainerManager {
    let mut manager = Agent37ContainerManager::new(&fake.settings(), PendingCommands::new())
        .expect("the manager should build");
    manager.pool = depth;
    manager.pool_shape = Some(default_shape());
    manager
}

fn default_shape() -> Shape {
    shape_for_size(SandboxSize::Default, InstanceType::default()).expect("vm has a default shape")
}

/// An unclaimed pool member at the default shape, in `status`.
fn seed_member(fake: &FakeAgent37, status: &str) -> String {
    let mut fields = tagged(None, Some(TEST_DEPLOYMENT), 0);
    fields["metadata"][POOL_LABEL] = json!(POOL_READY);
    fields["status"] = json!(status);
    fields["resources"] = serde_json::to_value(default_shape()).expect("shape serializes");
    fake.seed(fields)
}

fn spawn_command(size: SandboxSize) -> SpawnContainer {
    SpawnContainer {
        session_id: SESSION,
        kind: AgentKind::SandboxedCoder,
        size,
        egress: test_egress(),
    }
}

fn instance(fake: &FakeAgent37, id: &str) -> Value {
    fake.instances()
        .into_iter()
        .find(|instance| instance["id"] == json!(id))
        .unwrap_or(Value::Null)
}

fn sequence(fake: &FakeAgent37, id: &str) -> Vec<String> {
    fake.requests()
        .iter()
        .filter(|request| request.path.contains(id))
        .map(|request| format!("{} {}", request.method, request.path))
        .collect()
}

/// One round fills the pool: each member is created locked, carries the pool
/// label and no session, and the ones kept stopped are stopped. A second round
/// with nothing missing creates nothing.
#[tokio::test]
async fn a_refill_creates_the_missing_members_and_stops_the_stopped_ones() {
    let fake = FakeAgent37::start().await;
    let manager = pooled_manager(
        &fake,
        PoolDepth {
            running: 1,
            stopped: 2,
        },
    );

    manager.refill_pool().await;

    let creates = fake.creates();
    assert_eq!(creates.len(), 3);
    for body in &creates {
        assert_eq!(body["metadata"][POOL_LABEL], json!(POOL_READY));
        assert!(body["metadata"][SESSION_LABEL].is_null(), "no session label");
        assert_eq!(body["env"].as_object().map(serde_json::Map::len), Some(1));
        assert!(body["network"]["allow"].is_array(), "created locked");
    }
    let statuses: Vec<Value> = fake
        .instances()
        .iter()
        .map(|instance| instance["status"].clone())
        .collect();
    assert_eq!(
        statuses.iter().filter(|status| **status == json!("stopped")).count(),
        2
    );
    assert_eq!(
        statuses.iter().filter(|status| **status == json!("running")).count(),
        1
    );

    manager.refill_pool().await;
    assert_eq!(fake.creates().len(), 3, "a full pool creates nothing");
}

/// A lowered depth trims the pool: the extra members are deleted.
#[tokio::test]
async fn a_refill_deletes_members_over_the_depth() {
    let fake = FakeAgent37::start().await;
    for _ in 0..3 {
        seed_member(&fake, "stopped");
    }
    let manager = pooled_manager(
        &fake,
        PoolDepth {
            running: 0,
            stopped: 1,
        },
    );

    manager.refill_pool().await;

    assert_eq!(fake.ids().len(), 1);
    assert!(fake.creates().is_empty());
}

/// A spawn at the pool's shape takes a stopped member instead of creating:
/// the member is relabelled for the session, given the session's
/// environment, then started, and nothing new is created for the session.
#[tokio::test]
async fn a_spawn_claims_a_stopped_member_and_starts_it_with_the_sessions_environment() {
    let fake = FakeAgent37::start().await;
    let member = seed_member(&fake, "stopped");
    let manager = pooled_manager(
        &fake,
        PoolDepth {
            running: 0,
            stopped: 1,
        },
    );

    let _attachment = manager
        .spawn(spawn_command(SandboxSize::Default))
        .await
        .expect("spawn");

    assert!(fake.creates().is_empty(), "no create for the session");
    let claimed = instance(&fake, &member);
    assert_eq!(claimed["metadata"][SESSION_LABEL], json!(SESSION.to_string()));
    assert!(claimed["metadata"][POOL_LABEL].is_null(), "no longer a member");
    assert_eq!(claimed["status"], json!("running"));
    assert!(fake.env_of(&member)[EGRESS_URL_VARIABLE].is_string());
    let calls = sequence(&fake, &member);
    let edited = calls
        .iter()
        .position(|call| call.starts_with("PATCH"))
        .expect("an edit");
    let started = calls
        .iter()
        .position(|call| call.ends_with("/start"))
        .expect("a start");
    assert!(edited < started, "the environment is stored before the start");
    assert_eq!(
        manager.managed.cached(SESSION).map(|id| id.to_string()),
        Some(member)
    );
}

/// A running member is stopped before its start, because agent37 applies a
/// stored environment only on a start.
#[tokio::test]
async fn a_claimed_running_member_is_stopped_before_it_starts() {
    let fake = FakeAgent37::start().await;
    let member = seed_member(&fake, "running");
    let manager = pooled_manager(
        &fake,
        PoolDepth {
            running: 1,
            stopped: 0,
        },
    );

    let _attachment = manager
        .spawn(spawn_command(SandboxSize::Default))
        .await
        .expect("spawn");

    let calls = sequence(&fake, &member);
    let stopped = calls
        .iter()
        .position(|call| call.ends_with("/stop"))
        .expect("a stop");
    let started = calls
        .iter()
        .position(|call| call.ends_with("/start"))
        .expect("a start");
    assert!(stopped < started);
    assert!(fake.creates().is_empty());
}

/// A size the pool does not hold creates as before and leaves the member.
#[tokio::test]
async fn a_spawn_at_another_size_creates_and_leaves_the_pool_alone() {
    let fake = FakeAgent37::start().await;
    let member = seed_member(&fake, "stopped");
    let manager = pooled_manager(
        &fake,
        PoolDepth {
            running: 0,
            stopped: 1,
        },
    );

    let _attachment = manager
        .spawn(spawn_command(SandboxSize::Small))
        .await
        .expect("spawn");

    assert_eq!(fake.creates().len(), 1);
    assert_eq!(instance(&fake, &member)["metadata"][POOL_LABEL], json!(POOL_READY));
}

/// With the pool off, a spawn never lists or edits anything.
#[tokio::test]
async fn with_the_pool_off_a_spawn_creates_as_before() {
    let fake = FakeAgent37::start().await;
    seed_member(&fake, "stopped");
    let manager = Agent37ContainerManager::new(&fake.settings(), PendingCommands::new())
        .expect("the manager should build");

    let _attachment = manager
        .spawn(spawn_command(SandboxSize::Default))
        .await
        .expect("spawn");

    assert_eq!(fake.creates().len(), 1);
    assert_eq!(fake.count("GET", "/v1/instances"), 0);
}

struct NoSessions;

impl LiveSessions for NoSessions {
    async fn is_live(&self, _: AgentSessionId) -> Result<bool> {
        Ok(false)
    }
}

/// The orphan sweeper selects by the session label, so an old pool member,
/// which has none, is never deleted as an orphan.
#[tokio::test]
async fn the_orphan_sweeper_never_deletes_a_pool_member() {
    let fake = FakeAgent37::start().await;
    let member = seed_member(&fake, "stopped");
    let settings = fake.settings().for_test(
        Duration::from_secs(30),
        SweepLimits {
            max_deletes: 20,
            min_age: Duration::from_secs(0),
        },
    );
    let manager = Agent37ContainerManager::new(&settings, PendingCommands::new())
        .expect("the manager should build");

    manager
        .sweep_at(&NoSessions, 1_800_000_000)
        .await
        .expect("sweep");

    assert_eq!(fake.ids(), vec![member]);
}
