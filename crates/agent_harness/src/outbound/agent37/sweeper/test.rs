use std::collections::HashSet;
use std::time::Duration;

use serde_json::json;

use super::*;
use crate::domain::pending::PendingCommands;
use crate::outbound::agent37::fake::{FakeAgent37, TEST_DEPLOYMENT, tagged};
use crate::outbound::agent37::types::SweepLimits;

/// "Now" for every test, in epoch seconds.
const NOW: i64 = 1_800_000_000;
/// Created long enough ago to be judged.
const OLD: i64 = NOW - 3_600;
/// Created a moment ago.
const YOUNG: i64 = NOW - 30;

/// The sessions that exist. Any session in `unknown` cannot be checked.
#[derive(Default)]
struct Sessions {
    live: HashSet<AgentSessionId>,
    unknown: HashSet<AgentSessionId>,
}

impl LiveSessions for Sessions {
    async fn is_live(&self, session: AgentSessionId) -> Result<bool> {
        if self.unknown.contains(&session) {
            return Err(HarnessError::Container(
                "the session store is unreachable".to_owned(),
            ));
        }
        Ok(self.live.contains(&session))
    }
}

fn manager(fake: &FakeAgent37, max_deletes: u32) -> Agent37ContainerManager {
    let limits = SweepLimits {
        max_deletes,
        min_age: Duration::from_secs(600),
    };
    let settings = fake.settings().for_test(Duration::from_secs(30), limits);
    Agent37ContainerManager::new(&settings, PendingCommands::new())
        .expect("the manager should build")
}

fn ours(fake: &FakeAgent37, session: AgentSessionId, created: i64) -> String {
    fake.seed(tagged(
        Some(session.to_string().as_str()),
        Some(TEST_DEPLOYMENT),
        created,
    ))
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

/// The whole rule in one sweep: an orphan with our metadata goes, and
/// everything else stays, whatever else is true of it.
#[tokio::test]
async fn a_sweep_deletes_only_orphans_that_carry_our_metadata() {
    let fake = FakeAgent37::start().await;
    let orphan_session = AgentSessionId::new();
    let live_session = AgentSessionId::new();
    let young_session = AgentSessionId::new();
    let unknown_session = AgentSessionId::new();
    let foreign_session = AgentSessionId::new();

    let orphan = ours(&fake, orphan_session, OLD);
    let live = ours(&fake, live_session, OLD);
    let young = ours(&fake, young_session, YOUNG);
    let unknown = ours(&fake, unknown_session, OLD);
    // Not ours, each a different way. All of their sessions are gone.
    let untagged = fake.seed(json!({ "created": OLD }));
    let other_deployment = fake.seed(tagged(
        Some(foreign_session.to_string().as_str()),
        Some("other"),
        OLD,
    ));
    let no_deployment = fake.seed(tagged(
        Some(foreign_session.to_string().as_str()),
        None,
        OLD,
    ));
    let no_session = fake.seed(tagged(None, Some(TEST_DEPLOYMENT), OLD));
    let odd_metadata = fake.seed(json!({ "metadata": "not an object", "created": OLD }));
    // Ours, but not readable enough to judge.
    let bad_session = fake.seed(tagged(Some("not-a-session"), Some(TEST_DEPLOYMENT), OLD));
    let no_age_metadata = tagged(
        Some(AgentSessionId::new().to_string().as_str()),
        Some(TEST_DEPLOYMENT),
        0,
    )["metadata"]
        .clone();
    let no_age = fake.seed(json!({ "metadata": no_age_metadata, "created": "yesterday" }));

    let sessions = Sessions {
        live: HashSet::from([live_session, young_session]),
        unknown: HashSet::from([unknown_session]),
    };
    let report = manager(&fake, 20)
        .sweep_at(&sessions, NOW)
        .await
        .expect("the sweep should run");

    assert_eq!(
        report,
        SweepReport {
            listed: 11,
            ours: 6,
            deleted: 1,
            kept_live: 1,
            kept_young: 1,
            kept_unknown: 3,
            deferred: 0,
            failed: 0,
        }
    );
    assert_eq!(
        sorted(fake.ids()),
        sorted(vec![
            live,
            young,
            unknown,
            untagged,
            other_deployment,
            no_deployment,
            no_session,
            odd_metadata,
            bad_session,
            no_age,
        ])
    );
    assert!(!fake.ids().contains(&orphan));
    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{orphan}")), 1);
    let deletes = fake
        .requests()
        .iter()
        .filter(|request| request.method == "DELETE")
        .count();
    assert_eq!(deletes, 1, "exactly one delete was sent");
}

/// An instance with no metadata of ours is never deleted, even when nothing
/// at all is live.
#[tokio::test]
async fn a_sweep_never_touches_an_instance_without_our_metadata() {
    let fake = FakeAgent37::start().await;
    let gone = AgentSessionId::new().to_string();
    fake.seed(json!({ "created": OLD }));
    fake.seed(json!({ "metadata": {}, "created": OLD }));
    fake.seed(json!({ "metadata": { "session": gone }, "created": OLD }));
    fake.seed(tagged(Some(gone.as_str()), None, OLD));
    fake.seed(tagged(Some(gone.as_str()), Some("prod"), OLD));
    fake.seed(tagged(Some(gone.as_str()), Some("TEST"), OLD));
    fake.seed(tagged(None, Some(TEST_DEPLOYMENT), OLD));

    let report = manager(&fake, 20)
        .sweep_at(&Sessions::default(), NOW)
        .await
        .expect("the sweep should run");

    assert_eq!(report.listed, 7);
    assert_eq!(report.ours, 0);
    assert_eq!(report.deleted, 0);
    assert_eq!(fake.ids().len(), 7);
    assert!(
        fake.requests()
            .iter()
            .all(|request| request.method == "GET"),
        "a sweep that finds nothing of ours only lists"
    );
}

/// One sweep deletes at most its limit. The rest wait for the next one.
#[tokio::test]
async fn a_sweep_is_bounded() {
    let fake = FakeAgent37::start().await;
    for _ in 0..5 {
        ours(&fake, AgentSessionId::new(), OLD);
    }
    let manager = manager(&fake, 2);
    let nobody = Sessions::default();

    let first = manager
        .sweep_at(&nobody, NOW)
        .await
        .expect("the sweep should run");
    assert_eq!(first.deleted, 2);
    assert_eq!(first.deferred, 3);
    assert_eq!(fake.ids().len(), 3);

    let second = manager
        .sweep_at(&nobody, NOW)
        .await
        .expect("the sweep should run");
    assert_eq!(second.deleted, 2);
    assert_eq!(second.deferred, 1);

    let third = manager
        .sweep_at(&nobody, NOW)
        .await
        .expect("the sweep should run");
    assert_eq!(third.deleted, 1);
    assert_eq!(third.deferred, 0);
    assert!(fake.ids().is_empty());
}

/// A delete that fails is counted and counts against the limit, so a broken
/// API cannot make a sweep loop over the whole fleet.
#[tokio::test]
async fn a_failed_delete_is_counted_and_left_for_the_next_sweep() {
    let fake = FakeAgent37::start().await;
    ours(&fake, AgentSessionId::new(), OLD);
    ours(&fake, AgentSessionId::new(), OLD);
    fake.respond("delete", 500, json!({ "error": { "code": "internal" } }));

    let report = manager(&fake, 20)
        .sweep_at(&Sessions::default(), NOW)
        .await
        .expect("the sweep should run");

    assert_eq!(report.failed, 1);
    assert_eq!(report.deleted, 1);
    assert_eq!(fake.ids().len(), 1);
}

#[tokio::test]
async fn a_sweep_that_cannot_list_deletes_nothing() {
    let fake = FakeAgent37::start().await;
    ours(&fake, AgentSessionId::new(), OLD);
    fake.respond("list", 503, json!({ "error": { "code": "unavailable" } }));

    let outcome = manager(&fake, 20).sweep_at(&Sessions::default(), NOW).await;

    assert!(matches!(outcome, Err(HarnessError::Container(_))));
    assert_eq!(fake.ids().len(), 1);
}

/// The provider switch sweeps through the same port.
#[tokio::test]
async fn the_provider_switch_sweeps_its_agent37_arm() {
    let fake = FakeAgent37::start().await;
    // Created at the epoch, so it is old by the real clock `sweep` reads.
    let orphan = ours(&fake, AgentSessionId::new(), 0);
    let containers = HarnessContainers::Agent37(manager(&fake, 20));

    let report = containers
        .sweep(&Sessions::default())
        .await
        .expect("the sweep should run");

    assert_eq!(report.deleted, 1);
    assert!(!fake.ids().contains(&orphan));
}
