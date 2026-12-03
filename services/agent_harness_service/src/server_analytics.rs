//! The harness's one PostHog capture path for server events: LLM analytics
//! (`$ai_generation`), MCP analytics (`$mcp_*`), error tracking
//! (`$exception`), and routine and integration product events
//! (`routine_run_finished`, `integration_connected`,
//! `integration_disconnected`).
//!
//! Capturing never waits and never fails the work it describes: events go
//! into a bounded queue (dropped when it is full) that one background task
//! drains, attributes to the person's team and posts to PostHog's `/batch/`
//! endpoint. A failed post is logged at warn and dropped.
//!
//! People are identified by the same opaque id the web app uses
//! ([`analytics_client::opaque_distinct_id`]), never by the account id, which
//! embeds the email, and events carry the same `team` group and `env`
//! properties as the browser's, plus the account site's `organization` group
//! (the platform organization the team is linked to) when there is one.
//!
//! Off unless `POSTHOG_CAPTURE_API_KEY` is set. This is deliberately not
//! `POSTHOG_API_KEY`: in this service that key also turns on PostHog-flagged
//! features.

pub mod exceptions;
pub mod generations;
pub mod turns;

#[cfg(test)]
pub(crate) mod test;

use std::{
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use analytics_client::{PostHogBatchSender, ProductEventProperties, opaque_distinct_id};
use entity_access::{domain::ports::AccessRepository, outbound::PgAccessRepository};
use futures::future::BoxFuture;
use lru::LruCache;
use macro_env::Environment;
use macro_user_id::user_id::MacroUserIdStr;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

macro_env_var::maybe_env_vars!(
    /// PostHog project token for server-side capture (LLM, MCP and error
    /// events). Unset, nothing is sent. Separate from `POSTHOG_API_KEY`, which
    /// also turns on PostHog-flagged features.
    pub struct PosthogCaptureApiKey;
    /// PostHog ingestion origin for server-side capture; defaults to
    /// [`DEFAULT_HOST`].
    pub struct PosthogCaptureHost;
);

/// The US ingestion origin, where the project lives.
pub const DEFAULT_HOST: &str = "https://us.i.posthog.com";

/// Events waiting to be sent; past this, new ones are dropped.
const QUEUE_CAPACITY: usize = 10_000;
/// Most events in one batch request.
const MAX_BATCH: usize = 200;
/// How often a partial batch is sent.
const FLUSH_EVERY: Duration = Duration::from_secs(2);
/// How long a person's team is reused before it is read again.
const TEAM_TTL: Duration = Duration::from_secs(10 * 60);
/// People whose team is remembered at once.
const TEAM_CACHE_CAPACITY: usize = 10_000;
/// The `$lib` server events carry, so they can be told from the browser's.
const LIB: &str = "amalgament-server";

/// Who an event is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Subject {
    /// A person, identified by their opaque id and grouped by their team.
    User(MacroUserIdStr<'static>),
    /// Not a person (a service, an unauthenticated request): recorded under
    /// this fixed id without a person profile.
    Anonymous(&'static str),
}

struct Pending {
    subject: Subject,
    event: &'static str,
    properties: Map<String, Value>,
    at: chrono::DateTime<chrono::Utc>,
}

/// Records server events to PostHog, or nothing when capture is off. Cheap
/// to clone; every clone shares one queue and one sender.
#[derive(Clone)]
pub struct ServerAnalytics {
    queue: Option<mpsc::Sender<Pending>>,
}

impl ServerAnalytics {
    /// Analytics that records nothing.
    pub fn disabled() -> Self {
        Self { queue: None }
    }

    /// Capture from `POSTHOG_CAPTURE_API_KEY` and `POSTHOG_CAPTURE_HOST`, or
    /// disabled when the key is unset or blank. The sender runs on `tasks`
    /// until `cancel` fires, then sends what is queued and stops.
    pub fn from_env(
        environment: Environment,
        db: sqlx::PgPool,
        tasks: &TaskTracker,
        cancel: CancellationToken,
    ) -> Self {
        let api_key = PosthogCaptureApiKey::new().and_then(|key| key.value().map(str::to_owned));
        let host = PosthogCaptureHost::new().and_then(|host| host.value().map(str::to_owned));
        Self::from_capture_key(
            api_key.as_deref(),
            host.as_deref(),
            environment,
            db,
            tasks,
            cancel,
        )
    }

    /// Capture with the `POSTHOG_CAPTURE_API_KEY` value `api_key` and the
    /// `POSTHOG_CAPTURE_HOST` value `host`, or disabled when the key is unset
    /// or blank. Reads nothing else: `POSTHOG_API_KEY`, and the flags it turns
    /// on, play no part.
    pub fn from_capture_key(
        api_key: Option<&str>,
        host: Option<&str>,
        environment: Environment,
        db: sqlx::PgPool,
        tasks: &TaskTracker,
        cancel: CancellationToken,
    ) -> Self {
        let api_key = api_key.map(str::trim).filter(|key| !key.is_empty());
        let Some(api_key) = api_key else {
            tracing::info!("POSTHOG_CAPTURE_API_KEY unset; server analytics off");
            return Self::disabled();
        };
        let host = host.unwrap_or(DEFAULT_HOST);
        tracing::info!(%host, "server analytics on");
        Self::start(
            Arc::new(PostHogBatchSender::new(api_key.to_owned(), host)),
            Arc::new(PgTeams {
                access: PgAccessRepository::new(db.clone()),
                db,
            }),
            environment,
            tasks,
            cancel,
        )
    }

    /// Capture through `sink`, attributing people to the team `teams` reads.
    pub fn start(
        sink: Arc<dyn BatchSink>,
        teams: Arc<dyn TeamLookup>,
        environment: Environment,
        tasks: &TaskTracker,
        cancel: CancellationToken,
    ) -> Self {
        let (queue, received) = mpsc::channel(QUEUE_CAPACITY);
        let worker = Worker {
            sink,
            teams,
            team_cache: TeamCache::new(TEAM_CACHE_CAPACITY),
            environment,
        };
        tasks.spawn(worker.run(received, cancel));
        Self { queue: Some(queue) }
    }

    /// Whether events are sent anywhere.
    pub fn is_enabled(&self) -> bool {
        self.queue.is_some()
    }

    /// Queue `event` about `subject`. Never waits: when the queue is full the
    /// event is dropped.
    pub fn capture(&self, subject: Subject, event: &'static str, properties: Map<String, Value>) {
        let Some(queue) = &self.queue else {
            return;
        };
        let pending = Pending {
            subject,
            event,
            properties,
            at: chrono::Utc::now(),
        };
        if queue.try_send(pending).is_err() {
            tracing::debug!(
                event,
                "dropped a server analytics event: queue full or closed"
            );
        }
    }
}

/// An event's properties as the map [`ServerAnalytics::capture`] takes: the
/// fields of `properties`, or none when it does not serialize to an object.
pub fn properties_map<P: serde::Serialize>(properties: &P) -> Map<String, Value> {
    match serde_json::to_value(properties) {
        Ok(Value::Object(properties)) => properties,
        _ => Map::new(),
    }
}

/// Where finished batches go.
///
/// Object-safe so the host and tests can swap the transport.
pub trait BatchSink: Send + Sync {
    /// Post one batch of finished events.
    fn send(&self, events: Vec<Value>) -> BoxFuture<'_, Result<(), SendError>>;
}

/// A batch PostHog did not accept.
#[derive(Debug, thiserror::Error)]
pub enum SendError {
    /// The request failed or PostHog answered with an error status.
    #[error("PostHog batch request failed")]
    Http(#[source] reqwest::Error),
}

impl BatchSink for PostHogBatchSender {
    fn send(&self, events: Vec<Value>) -> BoxFuture<'_, Result<(), SendError>> {
        Box::pin(async move {
            PostHogBatchSender::send(self, events)
                .await
                .map_err(|error| SendError::Http(error.without_url()))
        })
    }
}

/// A person's team, and the platform organization it is linked to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Team {
    /// The workspace team: the `team` group.
    pub id: uuid::Uuid,
    /// The platform organization the team is linked to (the account site's
    /// `organization` group), or `None` when it has no link.
    pub organization: Option<uuid::Uuid>,
}

/// The team a person belongs to, if any.
///
/// Object-safe so tests can supply teams without a database.
pub trait TeamLookup: Send + Sync {
    /// The person's team, or `None` when they have none.
    fn team_of<'a>(
        &'a self,
        user: &'a MacroUserIdStr<'static>,
    ) -> BoxFuture<'a, Result<Option<Team>, TeamLookupError>>;
}

/// A team that could not be read; the event goes without a group.
#[derive(Debug, thiserror::Error)]
#[error("the team could not be read")]
pub struct TeamLookupError;

struct PgTeams {
    access: PgAccessRepository,
    db: sqlx::PgPool,
}

impl TeamLookup for PgTeams {
    fn team_of<'a>(
        &'a self,
        user: &'a MacroUserIdStr<'static>,
    ) -> BoxFuture<'a, Result<Option<Team>, TeamLookupError>> {
        Box::pin(async move {
            let team_id = self
                .access
                .get_user_team(&user.0)
                .await
                .map(|team| team.map(|team| team.team_id))
                .map_err(|error| {
                    tracing::warn!(error = ?error, "failed to resolve team for server analytics");
                    TeamLookupError
                })?;
            let Some(team_id) = team_id else {
                return Ok(None);
            };
            // Read on the sender's task, off every request path, and cached
            // with the team (TEAM_TTL). Unchecked at compile time so the
            // offline query cache needs no new entry.
            let organization = sqlx::query_scalar::<_, uuid::Uuid>(
                "SELECT platform_org_id FROM amalgament_team_link WHERE macro_team_id = $1",
            )
            .bind(team_id)
            .fetch_optional(&self.db)
            .await
            .map_err(|error| {
                tracing::warn!(error = ?error, "failed to resolve platform organization for server analytics");
                TeamLookupError
            })?;
            Ok(Some(Team {
                id: team_id,
                organization,
            }))
        })
    }
}

struct Worker {
    sink: Arc<dyn BatchSink>,
    teams: Arc<dyn TeamLookup>,
    team_cache: TeamCache,
    environment: Environment,
}

impl Worker {
    async fn run(self, mut received: mpsc::Receiver<Pending>, cancel: CancellationToken) {
        let mut batch = Vec::new();
        let mut flush_tick = tokio::time::interval(FLUSH_EVERY);
        flush_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = cancel.cancelled() => {
                    while let Ok(pending) = received.try_recv() {
                        batch.push(self.finish(pending).await);
                        if batch.len() >= MAX_BATCH {
                            self.flush(&mut batch).await;
                        }
                    }
                    self.flush(&mut batch).await;
                    return;
                }
                next = received.recv() => {
                    let Some(pending) = next else {
                        self.flush(&mut batch).await;
                        return;
                    };
                    batch.push(self.finish(pending).await);
                    if batch.len() >= MAX_BATCH {
                        self.flush(&mut batch).await;
                    }
                }
                _ = flush_tick.tick() => self.flush(&mut batch).await,
            }
        }
    }

    async fn flush(&self, batch: &mut Vec<Value>) {
        if batch.is_empty() {
            return;
        }
        let events = std::mem::take(batch);
        let count = events.len();
        // Warn, never error: an error here would be reported as an exception
        // through this same path.
        let _ = self.sink.send(events).await.inspect_err(|error| {
            tracing::warn!(error = ?error, count, "dropped a server analytics batch");
        });
    }

    async fn finish(&self, pending: Pending) -> Value {
        let team = match &pending.subject {
            Subject::User(user) => self.team(user).await,
            Subject::Anonymous(_) => None,
        };
        finished_event(pending, team, self.environment)
    }

    /// The person's team, from the cache when fresh. A failed read is not
    /// cached, so the next event tries again.
    async fn team(&self, user: &MacroUserIdStr<'static>) -> Option<Team> {
        if let Some(team) = self.team_cache.get(user, Instant::now()) {
            return team;
        }
        let team = self.teams.team_of(user).await.ok()?;
        self.team_cache.put(user.clone(), team, Instant::now());
        team
    }
}

/// The wire event: identity, time and properties with the web app's context
/// (`env`, `macro_environment`, `team_id`, the `team` group), plus the
/// account site's `organization` group when the team is linked to one.
fn finished_event(pending: Pending, team: Option<Team>, environment: Environment) -> Value {
    let (distinct_id, person) = match &pending.subject {
        Subject::User(user) => (opaque_distinct_id(user.as_ref()), !is_system(user)),
        Subject::Anonymous(id) => ((*id).to_owned(), false),
    };
    let mut properties = match serde_json::to_value(ProductEventProperties::new(
        pending.properties,
        environment,
        team.map(|team| team.id),
    )) {
        Ok(Value::Object(properties)) => properties,
        _ => Map::new(),
    };
    if let Some(organization) = team.and_then(|team| team.organization)
        && let Some(Value::Object(groups)) = properties.get_mut("$groups")
    {
        groups.insert("organization".to_owned(), json!(organization));
    }
    properties.insert("$lib".to_owned(), json!(LIB));
    // Server events carry the server's IP, never the person's.
    properties.insert("$geoip_disable".to_owned(), json!(true));
    if !person {
        properties.insert("$process_person_profile".to_owned(), json!(false));
    }
    json!({
        "event": pending.event,
        "distinct_id": distinct_id,
        "timestamp": pending.at.to_rfc3339(),
        "uuid": uuid::Uuid::now_v7(),
        "properties": properties,
    })
}

/// Background work runs as the system user, which is not a person.
fn is_system(user: &MacroUserIdStr<'static>) -> bool {
    *user == *ai_usage::SYSTEM_USER_ID
}

/// Each person's team and its organization (or none), remembered for
/// [`TEAM_TTL`].
struct TeamCache {
    entries: Mutex<LruCache<MacroUserIdStr<'static>, CachedTeam>>,
}

#[derive(Clone, Copy)]
struct CachedTeam {
    team: Option<Team>,
    read_at: Instant,
}

impl TeamCache {
    fn new(capacity: usize) -> Self {
        Self {
            entries: Mutex::new(LruCache::new(
                NonZeroUsize::new(capacity).unwrap_or(NonZeroUsize::MIN),
            )),
        }
    }

    /// The person's team as read within [`TEAM_TTL`] of `now`, or `None`
    /// when it has to be read again.
    fn get(&self, user: &MacroUserIdStr<'static>, now: Instant) -> Option<Option<Team>> {
        let mut entries = self.entries.lock().ok()?;
        let cached = *entries.get(user)?;
        if now.saturating_duration_since(cached.read_at) < TEAM_TTL {
            return Some(cached.team);
        }
        entries.pop(user);
        None
    }

    fn put(&self, user: MacroUserIdStr<'static>, team: Option<Team>, read_at: Instant) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.put(user, CachedTeam { team, read_at });
        }
    }
}
