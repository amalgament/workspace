use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Records every batch, or fails every send.
#[derive(Default)]
struct FakeSink {
    batches: Mutex<Vec<Vec<Value>>>,
    fail: bool,
    attempts: AtomicUsize,
}

impl BatchSink for FakeSink {
    fn send(&self, events: Vec<Value>) -> BoxFuture<'_, Result<(), SendError>> {
        Box::pin(async move {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                // A real transport error, without the network.
                let error = reqwest::Client::new()
                    .get("not a url")
                    .build()
                    .expect_err("an invalid URL");
                return Err(SendError::Http(error));
            }
            self.batches.lock().unwrap().push(events);
            Ok(())
        })
    }
}

struct FixedTeams(Option<Team>);

impl TeamLookup for FixedTeams {
    fn team_of<'a>(
        &'a self,
        _user: &'a MacroUserIdStr<'static>,
    ) -> BoxFuture<'a, Result<Option<Team>, TeamLookupError>> {
        Box::pin(async move { Ok(self.0) })
    }
}

const TEAM: &str = "7f9c2b1e-3d4a-4c5b-8e6f-1a2b3c4d5e6f";
const ORGANIZATION: &str = "0b5e8f4a-9c1d-4e2f-a3b4-c5d6e7f8a9b0";

fn team(organization: Option<&str>) -> Team {
    Team {
        id: uuid::Uuid::parse_str(TEAM).unwrap(),
        organization: organization.map(|id| uuid::Uuid::parse_str(id).unwrap()),
    }
}

pub(crate) fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str("macro|user-1@example.com").unwrap()
}

/// Analytics over `sink`, and a way to stop it once everything is sent.
pub(crate) fn started(
    sink: Arc<dyn BatchSink>,
) -> (ServerAnalytics, TaskTracker, CancellationToken) {
    started_with(sink, Some(team(None)))
}

/// Analytics over `sink` whose people all belong to `team`.
fn started_with(
    sink: Arc<dyn BatchSink>,
    team: Option<Team>,
) -> (ServerAnalytics, TaskTracker, CancellationToken) {
    let tasks = TaskTracker::new();
    let cancel = CancellationToken::new();
    let analytics = ServerAnalytics::start(
        sink,
        Arc::new(FixedTeams(team)),
        Environment::Production,
        &tasks,
        cancel.clone(),
    );
    (analytics, tasks, cancel)
}

pub(crate) async fn stop(tasks: TaskTracker, cancel: CancellationToken) {
    cancel.cancel();
    tasks.close();
    tasks.wait().await;
}

/// Every event `sink` received, in order.
fn sent(sink: &FakeSink) -> Vec<Value> {
    sink.batches
        .lock()
        .unwrap()
        .iter()
        .flatten()
        .cloned()
        .collect()
}

/// A recording sink for other modules' tests, and its events.
pub(crate) struct Recorder(Arc<FakeSink>);

impl Recorder {
    pub(crate) fn new() -> (Self, Arc<dyn BatchSink>) {
        let sink = Arc::new(FakeSink::default());
        (Self(sink.clone()), sink)
    }

    pub(crate) fn events(&self) -> Vec<Value> {
        sent(&self.0)
    }
}

#[tokio::test]
async fn a_persons_event_uses_the_web_apps_identity_and_team_group() {
    let sink = Arc::new(FakeSink::default());
    let (analytics, tasks, cancel) = started(sink.clone());
    let mut properties = Map::new();
    properties.insert("$mcp_tool_name".to_owned(), json!("ContentSearch"));

    analytics.capture(Subject::User(user()), "$mcp_tool_call", properties);
    stop(tasks, cancel).await;

    let events = sent(&sink);
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event["event"], json!("$mcp_tool_call"));
    assert_eq!(
        event["distinct_id"],
        json!(opaque_distinct_id("macro|user-1@example.com"))
    );
    assert!(event["timestamp"].is_string());
    assert!(event["uuid"].is_string());
    assert_eq!(
        event["properties"],
        json!({
            "$mcp_tool_name": "ContentSearch",
            "env": "PROD",
            "macro_environment": "prod",
            "team_id": TEAM,
            "$groups": { "team": TEAM },
            "$lib": "amalgament-server",
            "$geoip_disable": true,
        })
    );
    // The account id embeds the email; it must never leave.
    assert!(!event.to_string().contains("example.com"));
}

#[tokio::test]
async fn an_anonymous_event_has_no_person_or_group() {
    let sink = Arc::new(FakeSink::default());
    let (analytics, tasks, cancel) = started(sink.clone());

    analytics.capture(
        Subject::Anonymous("mcp:anonymous"),
        "$mcp_auth_failed",
        Map::new(),
    );
    stop(tasks, cancel).await;

    let event = &sent(&sink)[0];
    assert_eq!(event["distinct_id"], json!("mcp:anonymous"));
    assert_eq!(event["properties"]["$process_person_profile"], json!(false));
    assert!(event["properties"].get("$groups").is_none());
}

#[tokio::test]
async fn the_system_user_is_not_a_person() {
    let sink = Arc::new(FakeSink::default());
    let (analytics, tasks, cancel) = started(sink.clone());

    analytics.capture(
        Subject::User(ai_usage::SYSTEM_USER_ID.clone()),
        "$ai_generation",
        Map::new(),
    );
    stop(tasks, cancel).await;

    assert_eq!(
        sent(&sink)[0]["properties"]["$process_person_profile"],
        json!(false)
    );
}

#[tokio::test]
async fn events_are_sent_in_batches() {
    let sink = Arc::new(FakeSink::default());
    let (analytics, tasks, cancel) = started(sink.clone());

    for _ in 0..(MAX_BATCH + 1) {
        analytics.capture(Subject::User(user()), "$ai_generation", Map::new());
    }
    stop(tasks, cancel).await;

    let batches = sink.batches.lock().unwrap();
    assert_eq!(batches[0].len(), MAX_BATCH);
    assert_eq!(batches.iter().map(Vec::len).sum::<usize>(), MAX_BATCH + 1);
}

#[tokio::test]
async fn a_failing_sender_never_reaches_the_caller() {
    let sink = Arc::new(FakeSink {
        fail: true,
        ..FakeSink::default()
    });
    let (analytics, tasks, cancel) = started(sink.clone());

    // More than the queue holds: capture never waits and never fails.
    for _ in 0..(QUEUE_CAPACITY + 100) {
        analytics.capture(Subject::User(user()), "$ai_generation", Map::new());
    }
    stop(tasks, cancel).await;

    assert!(sink.attempts.load(Ordering::SeqCst) >= 1);
    assert!(sink.batches.lock().unwrap().is_empty());
}

#[test]
fn capture_is_off_without_a_key() {
    // The test environment sets no POSTHOG_CAPTURE_API_KEY.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let _guard = runtime.enter();
    let db = sqlx::PgPool::connect_lazy("postgres://localhost/unused").unwrap();
    let analytics = ServerAnalytics::from_env(
        Environment::Production,
        db,
        &TaskTracker::new(),
        CancellationToken::new(),
    );
    assert!(!analytics.is_enabled());

    let disabled = ServerAnalytics::disabled();
    assert!(!disabled.is_enabled());
    disabled.capture(Subject::User(user()), "$ai_generation", Map::new());
}

#[tokio::test]
async fn a_linked_teams_events_carry_the_organization_group() {
    let sink = Arc::new(FakeSink::default());
    let (analytics, tasks, cancel) = started_with(sink.clone(), Some(team(Some(ORGANIZATION))));

    analytics.capture(Subject::User(user()), "$ai_generation", Map::new());
    stop(tasks, cancel).await;

    let event = &sent(&sink)[0];
    assert_eq!(
        event["properties"]["$groups"],
        json!({ "team": TEAM, "organization": ORGANIZATION })
    );
    assert_eq!(
        event["distinct_id"],
        json!(opaque_distinct_id("macro|user-1@example.com"))
    );
}

#[tokio::test]
async fn an_unlinked_team_has_no_organization_group() {
    let sink = Arc::new(FakeSink::default());
    let (analytics, tasks, cancel) = started(sink.clone());

    analytics.capture(Subject::User(user()), "$ai_generation", Map::new());
    stop(tasks, cancel).await;

    assert_eq!(
        sent(&sink)[0]["properties"]["$groups"],
        json!({ "team": TEAM })
    );
}

#[tokio::test]
async fn a_teamless_person_has_no_groups() {
    let sink = Arc::new(FakeSink::default());
    let (analytics, tasks, cancel) = started_with(sink.clone(), None);

    analytics.capture(Subject::User(user()), "$ai_generation", Map::new());
    stop(tasks, cancel).await;

    assert!(sent(&sink)[0]["properties"].get("$groups").is_none());
}

#[test]
fn a_cached_team_is_reused_until_it_expires() {
    let cache = TeamCache::new(10);
    let team = team(Some(ORGANIZATION));
    let read_at = Instant::now();

    cache.put(user(), Some(team), read_at);

    assert_eq!(
        cache.get(&user(), read_at + Duration::from_secs(9 * 60)),
        Some(Some(team))
    );
    assert_eq!(
        cache.get(&user(), read_at + Duration::from_secs(10 * 60)),
        None
    );
    assert_eq!(cache.get(&user(), read_at), None);
}

#[test]
fn people_without_a_team_are_cached_as_teamless() {
    let cache = TeamCache::new(10);
    let read_at = Instant::now();
    cache.put(user(), None, read_at);
    assert_eq!(cache.get(&user(), read_at), Some(None));
}
