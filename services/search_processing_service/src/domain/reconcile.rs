//! Periodic reconcile of the search index against the databases.
//!
//! Live indexing is event driven: a producer publishes to Kafka and the
//! consumer in `inbound/kafka_consumer.rs` indexes. Every hop of that chain
//! can lose an event without anyone noticing (a publish that times out is
//! logged and dropped, the consumer commits before it processes, the document
//! sync worker swallows a failed callback, and uploaded files have no on-host
//! publisher at all). This task does not depend on any of it. On a fixed
//! interval it asks each source table for the rows that changed since a stored
//! watermark and sends them down the same idempotent indexing path the
//! backfill routes use, so anything created or changed is indexed within a
//! couple of minutes whether or not its event arrived.
//!
//! Per kind and run:
//!
//! 1. `since` is the stored watermark minus an overlap (rows whose
//!    transaction committed late, or whose timestamp came from another clock,
//!    are read twice instead of missed). With no watermark it is `now` minus
//!    the initial lookback.
//! 2. Rows changed at or after `since` are read in keyset pages, oldest
//!    first, and handed to the indexing path. Every write is a full upsert
//!    (or a removal, when the row is trashed) from current database state, so
//!    reading a row again is harmless.
//! 3. When the source is exhausted the watermark becomes the run's start
//!    time. When the row budget is spent first, the run stops, the watermark
//!    becomes the last row's change time, and an error is logged: the next run
//!    continues from there.
//!
//! A full sweep (every row, no budget) runs when none is recorded and then
//! once per sweep interval. It repairs what a timestamp cannot see: a change
//! that does not move the row's timestamp, and a restart longer than the
//! lookback.
//!
//! What this cannot do: discover a row that was hard deleted. Removal of those
//! stays with the delete events, and the search read path drops any hit whose
//! row is gone.

use std::{
    collections::HashMap,
    future::Future,
    sync::Mutex,
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use sqs_client::search::SearchQueueMessage;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{models::BackfillError, ports::SearchEventPublisher};

#[cfg(test)]
mod test;

/// One searchable entity family the reconcile task covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReconcileKind {
    Documents,
    Projects,
    Chats,
    Channels,
    Calls,
    CalendarEvents,
    Emails,
    AgentSessions,
}

impl ReconcileKind {
    /// Every kind, in the order a run visits them.
    pub const ALL: [ReconcileKind; 8] = [
        ReconcileKind::Documents,
        ReconcileKind::Projects,
        ReconcileKind::Channels,
        ReconcileKind::AgentSessions,
        ReconcileKind::Chats,
        ReconcileKind::CalendarEvents,
        ReconcileKind::Calls,
        ReconcileKind::Emails,
    ];

    /// Stable name used in logs and as the watermark key.
    pub fn as_str(self) -> &'static str {
        match self {
            ReconcileKind::Documents => "documents",
            ReconcileKind::Projects => "projects",
            ReconcileKind::Chats => "chats",
            ReconcileKind::Channels => "channels",
            ReconcileKind::Calls => "calls",
            ReconcileKind::CalendarEvents => "calendar-events",
            ReconcileKind::Emails => "emails",
            ReconcileKind::AgentSessions => "agent-sessions",
        }
    }

    /// Whether the periodic full sweep covers this kind. Email threads are
    /// left out: a mailbox is far larger than everything else together, and
    /// its `updated_at` moves on every change search cares about.
    pub fn in_full_sweep(self) -> bool {
        !matches!(self, ReconcileKind::Emails)
    }
}

/// Keyset position inside one run: the last row's change time and id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileCursor {
    pub changed_at: DateTime<Utc>,
    pub id: String,
}

/// One unit of indexing work.
#[derive(Debug)]
pub enum ReconcileWork {
    /// Handed to the search event queue; the queue workers index it.
    Queue(SearchQueueMessage),
    /// Reindexed directly, as the agent-session backfill does.
    AgentSession(Uuid),
}

/// One page of changed rows.
#[derive(Debug)]
pub struct ReconcilePage {
    pub work: Vec<ReconcileWork>,
    /// Source rows the page covered; zero means the source is exhausted.
    pub rows: usize,
    /// Where the next page starts; `None` ends the run.
    pub next: Option<ReconcileCursor>,
}

/// Reads the rows of one kind that changed at or after `since`, oldest first.
pub trait ReconcileSource: Send + Sync + 'static {
    fn changed(
        &self,
        kind: ReconcileKind,
        since: DateTime<Utc>,
        cursor: Option<ReconcileCursor>,
    ) -> impl Future<Output = Result<ReconcilePage, BackfillError>> + Send;
}

/// Durable watermarks, one per key.
pub trait WatermarkStore: Send + Sync + 'static {
    fn load(&self, key: &str)
    -> impl Future<Output = anyhow::Result<Option<DateTime<Utc>>>> + Send;
    fn save(&self, key: &str, at: DateTime<Utc>)
    -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// Converges one agent session's search projection on current state.
pub trait AgentSessionReindexer: Send + Sync + 'static {
    fn reindex(&self, id: Uuid) -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// Tunables of the reconcile task.
#[derive(Debug, Clone)]
pub struct ReconcileSettings {
    /// Kinds to reconcile, in order.
    pub kinds: Vec<ReconcileKind>,
    /// Time between runs.
    pub interval: Duration,
    /// How far behind the watermark each run starts reading.
    pub overlap: Duration,
    /// How far back the first run reads when no watermark is stored.
    pub initial_lookback: Duration,
    /// Rows per kind after which an incremental run stops and resumes next
    /// time.
    pub max_rows_per_run: usize,
    /// Time between full sweeps; `None` turns them off.
    pub full_sweep_interval: Option<Duration>,
}

/// What one kind's run did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindReport {
    pub kind: ReconcileKind,
    pub full_sweep: bool,
    pub since: DateTime<Utc>,
    pub rows: usize,
    pub pages: usize,
    /// Agent sessions whose direct reindex failed (logged, not retried here).
    pub failed_items: usize,
    /// The row budget ran out before the source did.
    pub behind: bool,
    /// The watermark the next run starts from (before the overlap).
    pub watermark: DateTime<Utc>,
}

const FULL_SWEEP_KEY: &str = "full-sweep";

fn watermark_key(kind: ReconcileKind) -> String {
    format!("search-reconcile-watermark:{}", kind.as_str())
}

fn full_sweep_key() -> String {
    format!("search-reconcile-watermark:{FULL_SWEEP_KEY}")
}

fn chrono_duration(duration: Duration) -> chrono::Duration {
    chrono::Duration::from_std(duration).unwrap_or(chrono::Duration::MAX)
}

/// Drives the reconcile runs. See the module documentation.
pub struct Reconciler<S, P, A, W> {
    source: S,
    publisher: P,
    agent_sessions: A,
    watermarks: W,
    settings: ReconcileSettings,
    /// The last watermark each key reached in this process. Used when the
    /// durable store cannot be read or written, so a store outage costs
    /// repeated work after a restart, not missed rows while running.
    memory: Mutex<HashMap<String, DateTime<Utc>>>,
}

impl<S, P, A, W> Reconciler<S, P, A, W>
where
    S: ReconcileSource,
    P: SearchEventPublisher,
    A: AgentSessionReindexer,
    W: WatermarkStore,
{
    pub fn new(
        source: S,
        publisher: P,
        agent_sessions: A,
        watermarks: W,
        settings: ReconcileSettings,
    ) -> Self {
        Self {
            source,
            publisher,
            agent_sessions,
            watermarks,
            settings,
            memory: Mutex::new(HashMap::new()),
        }
    }

    /// The newest of the stored and the in-process watermark for `key`.
    async fn load_watermark(&self, key: &str) -> Option<DateTime<Utc>> {
        let remembered = self
            .memory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
            .copied();
        let stored = match self.watermarks.load(key).await {
            Ok(stored) => stored,
            Err(error) => {
                tracing::warn!(error = ?error, key, "could not read the search reconcile watermark; using the in-process value");
                None
            }
        };
        match (stored, remembered) {
            (Some(stored), Some(remembered)) => Some(stored.max(remembered)),
            (stored, remembered) => stored.or(remembered),
        }
    }

    async fn save_watermark(&self, key: &str, at: DateTime<Utc>) {
        self.memory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.to_string(), at);
        if let Err(error) = self.watermarks.save(key, at).await {
            tracing::warn!(error = ?error, key, "could not store the search reconcile watermark; it is kept in process only");
        }
    }

    /// Hands one page's work to the indexing path. A queue publish failure
    /// fails the run (the watermark stays, the next run retries). A single
    /// agent session that cannot be reindexed is logged and counted, so one
    /// bad session cannot hold every other one back.
    async fn apply(&self, work: Vec<ReconcileWork>) -> Result<usize, BackfillError> {
        let mut messages = Vec::new();
        let mut sessions = Vec::new();
        for item in work {
            match item {
                ReconcileWork::Queue(message) => messages.push(message),
                ReconcileWork::AgentSession(id) => sessions.push(id),
            }
        }
        if !messages.is_empty() {
            self.publisher.publish(messages).await?;
        }
        let mut failed = 0;
        for id in sessions {
            if let Err(error) = self.agent_sessions.reindex(id).await {
                failed += 1;
                tracing::error!(error = ?error, agent_session_id = %id, "search reconcile could not reindex an agent session");
            }
        }
        Ok(failed)
    }

    /// Runs one kind once. `full_sweep` reads every row with no row budget.
    pub async fn run_kind(
        &self,
        kind: ReconcileKind,
        now: DateTime<Utc>,
        full_sweep: bool,
        cancel: &CancellationToken,
    ) -> Result<KindReport, BackfillError> {
        let key = watermark_key(kind);
        let since = if full_sweep {
            DateTime::<Utc>::UNIX_EPOCH
        } else {
            match self.load_watermark(&key).await {
                Some(watermark) => watermark - chrono_duration(self.settings.overlap),
                None => now - chrono_duration(self.settings.initial_lookback),
            }
        };

        let mut cursor: Option<ReconcileCursor> = None;
        let mut rows = 0usize;
        let mut pages = 0usize;
        let mut failed_items = 0usize;
        let mut behind = false;
        let mut cancelled = false;

        loop {
            if cancel.is_cancelled() {
                cancelled = true;
                break;
            }
            let page = self.source.changed(kind, since, cursor.clone()).await?;
            if page.rows == 0 {
                break;
            }
            // More rows exist and the budget is spent. Stop only once the
            // change time has moved past `since`: resuming needs a later
            // starting point, and a bulk write can stamp more rows with one
            // timestamp than the budget holds. This page is not applied; the
            // next run reads it again.
            let over_budget = !full_sweep && rows >= self.settings.max_rows_per_run;
            if over_budget && cursor.as_ref().is_some_and(|c| c.changed_at > since) {
                behind = true;
                break;
            }
            failed_items += self.apply(page.work).await?;
            rows += page.rows;
            pages += 1;
            let Some(next) = page.next else { break };
            cursor = Some(next);
        }

        // A cancelled run read only part of its window, so it claims nothing.
        let watermark = if cancelled {
            since + chrono_duration(self.settings.overlap)
        } else if behind {
            // The next run reads from the last row's change time, inclusive.
            let resume_from = cursor.as_ref().map_or(since, |c| c.changed_at);
            (resume_from + chrono_duration(self.settings.overlap)).min(now)
        } else {
            now
        };
        if !cancelled {
            self.save_watermark(&key, watermark).await;
        }

        Ok(KindReport {
            kind,
            full_sweep,
            since,
            rows,
            pages,
            failed_items,
            behind,
            watermark,
        })
    }

    /// Whether a full sweep is due at `now`.
    async fn full_sweep_due(&self, now: DateTime<Utc>) -> bool {
        let Some(interval) = self.settings.full_sweep_interval else {
            return false;
        };
        match self.load_watermark(&full_sweep_key()).await {
            Some(last) => now - last >= chrono_duration(interval),
            None => true,
        }
    }

    /// Runs every configured kind once and logs one line per kind. A kind
    /// that fails is logged and does not stop the others.
    pub async fn run_once(
        &self,
        now: DateTime<Utc>,
        cancel: &CancellationToken,
    ) -> Vec<KindReport> {
        let sweep = self.full_sweep_due(now).await;
        let mut reports = Vec::new();
        let mut sweep_complete = sweep;

        for &kind in &self.settings.kinds {
            if cancel.is_cancelled() {
                sweep_complete = false;
                break;
            }
            let full_sweep = sweep && kind.in_full_sweep();
            let started = Instant::now();
            match self.run_kind(kind, now, full_sweep, cancel).await {
                Ok(report) => {
                    let lag_seconds = (now - report.since).num_seconds();
                    tracing::info!(
                        kind = kind.as_str(),
                        full_sweep,
                        since = %report.since,
                        rows = report.rows,
                        pages = report.pages,
                        failed_items = report.failed_items,
                        behind = report.behind,
                        window_seconds = if full_sweep { 0 } else { lag_seconds },
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        "search reconcile run"
                    );
                    if report.behind {
                        tracing::error!(
                            kind = kind.as_str(),
                            rows = report.rows,
                            resumes_from = %report.watermark,
                            seconds_behind = (now - report.watermark).num_seconds(),
                            "search reconcile is behind: the row budget ran out before the changes did; the next run continues"
                        );
                    }
                    if cancel.is_cancelled() {
                        sweep_complete = false;
                    }
                    reports.push(report);
                }
                Err(error) => {
                    if full_sweep {
                        sweep_complete = false;
                    }
                    let seconds_behind = self
                        .load_watermark(&watermark_key(kind))
                        .await
                        .map(|watermark| (now - watermark).num_seconds());
                    tracing::error!(
                        error = ?error,
                        kind = kind.as_str(),
                        full_sweep,
                        seconds_behind,
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        "search reconcile run failed; the watermark is unchanged and the next run retries"
                    );
                }
            }
        }

        if sweep_complete {
            self.save_watermark(&full_sweep_key(), now).await;
            tracing::info!("search reconcile full sweep completed");
        }
        reports
    }

    /// Runs until `cancel` fires: once at start, then every interval. A run
    /// that overruns the interval delays the next one; runs never overlap.
    pub async fn run(&self, cancel: CancellationToken) {
        tracing::info!(
            interval_seconds = self.settings.interval.as_secs(),
            overlap_seconds = self.settings.overlap.as_secs(),
            max_rows_per_run = self.settings.max_rows_per_run,
            full_sweep_interval_seconds = self.settings.full_sweep_interval.map(|d| d.as_secs()),
            kinds = ?self.settings.kinds.iter().map(|kind| kind.as_str()).collect::<Vec<_>>(),
            "search reconcile task started"
        );
        let mut ticker = tokio::time::interval(self.settings.interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = ticker.tick() => {
                    self.run_once(Utc::now(), &cancel).await;
                }
            }
        }
        tracing::info!("search reconcile task stopped");
    }
}
