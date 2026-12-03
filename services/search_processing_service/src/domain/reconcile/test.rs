use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

use chrono::TimeZone as _;
use sqs_client::search::call::CallRecordMessage;

use super::*;

const OVERLAP: Duration = Duration::from_secs(120);
const LOOKBACK: Duration = Duration::from_secs(3600);

fn at(minute: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 16, 12, 0, 0).unwrap() + chrono::Duration::minutes(minute)
}

fn session_id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// A table of rows per kind, read with the real contract: rows changed at or
/// after `since`, oldest first, keyset paged by `(changed_at, id)`.
struct TableSource {
    rows: Mutex<Vec<(ReconcileKind, DateTime<Utc>, String)>>,
    page_size: usize,
    calls: Mutex<Vec<(ReconcileKind, DateTime<Utc>, Option<ReconcileCursor>)>>,
    failing: Mutex<Vec<ReconcileKind>>,
}

impl TableSource {
    fn new(page_size: usize) -> Self {
        Self {
            rows: Mutex::new(Vec::new()),
            page_size,
            calls: Mutex::new(Vec::new()),
            failing: Mutex::new(Vec::new()),
        }
    }

    fn insert(&self, kind: ReconcileKind, changed_at: DateTime<Utc>, id: &str) {
        self.rows
            .lock()
            .unwrap()
            .push((kind, changed_at, id.to_string()));
    }

    fn fail(&self, kind: ReconcileKind) {
        self.failing.lock().unwrap().push(kind);
    }

    fn sinces(&self, kind: ReconcileKind) -> Vec<DateTime<Utc>> {
        let mut sinces: Vec<_> = self
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, _, cursor)| *k == kind && cursor.is_none())
            .map(|(_, since, _)| *since)
            .collect();
        sinces.dedup();
        sinces
    }
}

impl ReconcileSource for TableSource {
    async fn changed(
        &self,
        kind: ReconcileKind,
        since: DateTime<Utc>,
        cursor: Option<ReconcileCursor>,
    ) -> Result<ReconcilePage, BackfillError> {
        self.calls
            .lock()
            .unwrap()
            .push((kind, since, cursor.clone()));
        if self.failing.lock().unwrap().contains(&kind) {
            return Err(BackfillError::Source(anyhow::anyhow!("source down")));
        }
        let mut rows: Vec<_> = self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, changed_at, id)| {
                *k == kind
                    && *changed_at >= since
                    && cursor
                        .as_ref()
                        .is_none_or(|c| (*changed_at, id.as_str()) > (c.changed_at, c.id.as_str()))
            })
            .cloned()
            .collect();
        rows.sort_by(|a, b| (a.1, &a.2).cmp(&(b.1, &b.2)));
        rows.truncate(self.page_size);
        let next = rows.last().map(|(_, changed_at, id)| ReconcileCursor {
            changed_at: *changed_at,
            id: id.clone(),
        });
        Ok(ReconcilePage {
            rows: rows.len(),
            work: rows
                .into_iter()
                .map(|(kind, _, id)| match kind {
                    ReconcileKind::AgentSessions => {
                        ReconcileWork::AgentSession(id.parse().expect("uuid id"))
                    }
                    _ => ReconcileWork::Queue(SearchQueueMessage::CallRecord(CallRecordMessage {
                        call_id: id,
                        index_override: None,
                    })),
                })
                .collect(),
            next,
        })
    }
}

#[derive(Default)]
struct RecordingPublisher {
    published: Mutex<Vec<String>>,
    down: AtomicBool,
}

impl RecordingPublisher {
    fn ids(&self) -> Vec<String> {
        self.published.lock().unwrap().clone()
    }
}

impl SearchEventPublisher for &'static RecordingPublisher {
    async fn publish(&self, messages: Vec<SearchQueueMessage>) -> Result<(), BackfillError> {
        if self.down.load(Ordering::Relaxed) {
            return Err(BackfillError::Publish(anyhow::anyhow!("queue down")));
        }
        let mut published = self.published.lock().unwrap();
        for message in messages {
            match message {
                SearchQueueMessage::CallRecord(call) => published.push(call.call_id),
                other => panic!("unexpected message {other:?}"),
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct RecordingSessions {
    reindexed: Mutex<Vec<Uuid>>,
    broken: Mutex<Vec<Uuid>>,
}

impl AgentSessionReindexer for &'static RecordingSessions {
    async fn reindex(&self, id: Uuid) -> anyhow::Result<()> {
        if self.broken.lock().unwrap().contains(&id) {
            anyhow::bail!("fold failed");
        }
        self.reindexed.lock().unwrap().push(id);
        Ok(())
    }
}

#[derive(Default)]
struct MemoryStore {
    values: Mutex<HashMap<String, DateTime<Utc>>>,
    down: AtomicBool,
}

impl MemoryStore {
    fn get(&self, kind: ReconcileKind) -> Option<DateTime<Utc>> {
        self.values
            .lock()
            .unwrap()
            .get(&watermark_key(kind))
            .copied()
    }
}

impl WatermarkStore for &'static MemoryStore {
    async fn load(&self, key: &str) -> anyhow::Result<Option<DateTime<Utc>>> {
        if self.down.load(Ordering::Relaxed) {
            anyhow::bail!("store down");
        }
        Ok(self.values.lock().unwrap().get(key).copied())
    }

    async fn save(&self, key: &str, at: DateTime<Utc>) -> anyhow::Result<()> {
        if self.down.load(Ordering::Relaxed) {
            anyhow::bail!("store down");
        }
        self.values.lock().unwrap().insert(key.to_string(), at);
        Ok(())
    }
}

struct Harness {
    source: &'static TableSource,
    publisher: &'static RecordingPublisher,
    sessions: &'static RecordingSessions,
    store: &'static MemoryStore,
    reconciler: Reconciler<
        &'static TableSource,
        &'static RecordingPublisher,
        &'static RecordingSessions,
        &'static MemoryStore,
    >,
}

impl ReconcileSource for &'static TableSource {
    async fn changed(
        &self,
        kind: ReconcileKind,
        since: DateTime<Utc>,
        cursor: Option<ReconcileCursor>,
    ) -> Result<ReconcilePage, BackfillError> {
        (**self).changed(kind, since, cursor).await
    }
}

fn harness(
    kinds: &[ReconcileKind],
    page_size: usize,
    max_rows_per_run: usize,
    full_sweep_interval: Option<Duration>,
) -> Harness {
    let source: &'static TableSource = Box::leak(Box::new(TableSource::new(page_size)));
    let publisher: &'static RecordingPublisher = Box::leak(Box::default());
    let sessions: &'static RecordingSessions = Box::leak(Box::default());
    let store: &'static MemoryStore = Box::leak(Box::default());
    let reconciler = Reconciler::new(
        source,
        publisher,
        sessions,
        store,
        ReconcileSettings {
            kinds: kinds.to_vec(),
            interval: Duration::from_secs(120),
            overlap: OVERLAP,
            initial_lookback: LOOKBACK,
            max_rows_per_run,
            full_sweep_interval,
        },
    );
    Harness {
        source,
        publisher,
        sessions,
        store,
        reconciler,
    }
}

fn live() -> CancellationToken {
    CancellationToken::new()
}

#[tokio::test]
async fn first_run_reads_the_lookback_window_and_stores_the_run_time() {
    let h = harness(&[ReconcileKind::Documents], 10, 100, None);
    h.source
        .insert(ReconcileKind::Documents, at(-90), "too-old");
    h.source.insert(ReconcileKind::Documents, at(-30), "recent");

    let reports = h.reconciler.run_once(at(0), &live()).await;

    assert_eq!(h.publisher.ids(), vec!["recent"]);
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].since, at(-60));
    assert_eq!(reports[0].rows, 1);
    assert!(!reports[0].behind);
    assert_eq!(h.store.get(ReconcileKind::Documents), Some(at(0)));
}

#[tokio::test]
async fn later_runs_read_from_the_watermark_minus_the_overlap() {
    let h = harness(&[ReconcileKind::Documents], 10, 100, None);
    h.reconciler.run_once(at(0), &live()).await;
    // Committed late: stamped one minute before the first run's watermark.
    h.source
        .insert(ReconcileKind::Documents, at(-1), "late-commit");
    h.source.insert(ReconcileKind::Documents, at(1), "new");

    let reports = h.reconciler.run_once(at(2), &live()).await;

    assert_eq!(reports[0].since, at(-2));
    assert_eq!(h.publisher.ids(), vec!["late-commit", "new"]);
    assert_eq!(h.store.get(ReconcileKind::Documents), Some(at(2)));
}

#[tokio::test]
async fn a_row_changed_again_is_indexed_again() {
    let h = harness(&[ReconcileKind::Documents], 10, 100, None);
    h.source.insert(ReconcileKind::Documents, at(-5), "doc");
    h.reconciler.run_once(at(0), &live()).await;
    h.source.rows.lock().unwrap()[0].1 = at(3);

    h.reconciler.run_once(at(4), &live()).await;

    assert_eq!(h.publisher.ids(), vec!["doc", "doc"]);
}

#[tokio::test]
async fn pages_until_the_source_is_exhausted() {
    let h = harness(&[ReconcileKind::Projects], 2, 100, None);
    for n in 0..5 {
        h.source
            .insert(ReconcileKind::Projects, at(-10 + n), &format!("p{n}"));
    }

    let reports = h.reconciler.run_once(at(0), &live()).await;

    assert_eq!(h.publisher.ids(), vec!["p0", "p1", "p2", "p3", "p4"]);
    assert_eq!(reports[0].rows, 5);
    assert_eq!(reports[0].pages, 3);
    assert!(!reports[0].behind);
}

#[tokio::test]
async fn a_spent_budget_stops_the_run_and_the_next_one_resumes() {
    let h = harness(&[ReconcileKind::Documents], 2, 4, None);
    for n in 0..7 {
        h.source
            .insert(ReconcileKind::Documents, at(-20 + n), &format!("d{n}"));
    }

    let first = h.reconciler.run_once(at(0), &live()).await;

    assert!(first[0].behind);
    assert_eq!(first[0].rows, 4);
    assert_eq!(h.publisher.ids(), vec!["d0", "d1", "d2", "d3"]);
    // The next run starts at the last row's change time, inclusive.
    assert_eq!(first[0].watermark, at(-17) + chrono_duration(OVERLAP));

    let second = h.reconciler.run_once(at(2), &live()).await;

    assert_eq!(second[0].since, at(-17));
    assert!(!second[0].behind);
    assert_eq!(
        h.publisher.ids(),
        vec!["d0", "d1", "d2", "d3", "d3", "d4", "d5", "d6"]
    );
    assert_eq!(h.store.get(ReconcileKind::Documents), Some(at(2)));
}

#[tokio::test]
async fn rows_sharing_one_timestamp_are_never_cut_by_the_budget() {
    // A bulk write stamps more rows than the budget holds with one time. A
    // watermark cannot resume inside a timestamp, so the run keeps going.
    let h = harness(&[ReconcileKind::Documents], 2, 2, None);
    for n in 0..6 {
        h.source
            .insert(ReconcileKind::Documents, at(-60), &format!("d{n}"));
    }

    let reports = h.reconciler.run_once(at(0), &live()).await;

    assert_eq!(reports[0].rows, 6);
    assert!(!reports[0].behind);
    assert_eq!(h.store.get(ReconcileKind::Documents), Some(at(0)));
}

#[tokio::test]
async fn a_queue_failure_leaves_the_watermark_for_the_next_run() {
    let h = harness(&[ReconcileKind::Documents], 10, 100, None);
    h.reconciler.run_once(at(0), &live()).await;
    h.source.insert(ReconcileKind::Documents, at(1), "doc");
    h.publisher.down.store(true, Ordering::Relaxed);

    let failed = h.reconciler.run_once(at(2), &live()).await;

    assert!(failed.is_empty());
    assert_eq!(h.store.get(ReconcileKind::Documents), Some(at(0)));

    h.publisher.down.store(false, Ordering::Relaxed);
    h.reconciler.run_once(at(4), &live()).await;

    assert_eq!(h.publisher.ids(), vec!["doc"]);
    assert_eq!(h.store.get(ReconcileKind::Documents), Some(at(4)));
}

#[tokio::test]
async fn agent_sessions_are_reindexed_directly_and_one_failure_does_not_block_the_rest() {
    let h = harness(&[ReconcileKind::AgentSessions], 10, 100, None);
    for n in 1..=3 {
        h.source.insert(
            ReconcileKind::AgentSessions,
            at(-10 + n as i64),
            &session_id(n).to_string(),
        );
    }
    h.sessions.broken.lock().unwrap().push(session_id(2));

    let reports = h.reconciler.run_once(at(0), &live()).await;

    assert_eq!(
        *h.sessions.reindexed.lock().unwrap(),
        vec![session_id(1), session_id(3)]
    );
    assert!(h.publisher.ids().is_empty());
    assert_eq!(reports[0].failed_items, 1);
    assert_eq!(h.store.get(ReconcileKind::AgentSessions), Some(at(0)));
}

#[tokio::test]
async fn a_failing_kind_does_not_stop_the_others() {
    let h = harness(
        &[ReconcileKind::Documents, ReconcileKind::Projects],
        10,
        100,
        None,
    );
    h.source.fail(ReconcileKind::Documents);
    h.source.insert(ReconcileKind::Projects, at(-1), "project");

    let reports = h.reconciler.run_once(at(0), &live()).await;

    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].kind, ReconcileKind::Projects);
    assert_eq!(h.publisher.ids(), vec!["project"]);
    assert_eq!(h.store.get(ReconcileKind::Documents), None);
}

#[tokio::test]
async fn a_store_outage_falls_back_to_the_in_process_watermark() {
    let h = harness(&[ReconcileKind::Documents], 10, 100, None);
    h.store.down.store(true, Ordering::Relaxed);
    h.reconciler.run_once(at(0), &live()).await;
    h.source.insert(ReconcileKind::Documents, at(-30), "old");
    h.source.insert(ReconcileKind::Documents, at(1), "new");

    let reports = h.reconciler.run_once(at(2), &live()).await;

    // Not the lookback window again: the first run's watermark was remembered.
    assert_eq!(reports[0].since, at(-2));
    assert_eq!(h.publisher.ids(), vec!["new"]);
}

#[tokio::test]
async fn the_first_run_sweeps_everything_but_email_and_then_waits_an_interval() {
    let sweep_every = Duration::from_secs(24 * 3600);
    let h = harness(
        &[ReconcileKind::Documents, ReconcileKind::Emails],
        10,
        1,
        Some(sweep_every),
    );
    h.source
        .insert(ReconcileKind::Documents, at(-100_000), "ancient-doc");
    h.source
        .insert(ReconcileKind::Documents, at(-99_000), "old-doc");
    h.source
        .insert(ReconcileKind::Emails, at(-100_000), "ancient-thread");
    h.source.insert(ReconcileKind::Emails, at(-5), "thread");

    let reports = h.reconciler.run_once(at(0), &live()).await;

    // The sweep ignores the row budget (1) and the lookback; email does not.
    assert_eq!(h.publisher.ids(), vec!["ancient-doc", "old-doc", "thread"]);
    assert!(reports[0].full_sweep);
    assert_eq!(reports[0].since, DateTime::<Utc>::UNIX_EPOCH);
    assert!(!reports[1].full_sweep);
    assert_eq!(reports[1].since, at(-60));

    h.reconciler.run_once(at(2), &live()).await;
    assert_eq!(
        h.source.sinces(ReconcileKind::Documents),
        vec![DateTime::<Utc>::UNIX_EPOCH, at(-2)]
    );

    let next_day = h.reconciler.run_once(at(24 * 60), &live()).await;
    assert!(next_day[0].full_sweep);
}

#[tokio::test]
async fn a_sweep_with_a_failed_kind_is_due_again_next_run() {
    let h = harness(
        &[ReconcileKind::Documents, ReconcileKind::Projects],
        10,
        100,
        Some(Duration::from_secs(24 * 3600)),
    );
    h.source.fail(ReconcileKind::Projects);
    h.reconciler.run_once(at(0), &live()).await;
    h.source.failing.lock().unwrap().clear();

    let reports = h.reconciler.run_once(at(2), &live()).await;

    assert!(reports.iter().all(|report| report.full_sweep));
    let after = h.reconciler.run_once(at(4), &live()).await;
    assert!(after.iter().all(|report| !report.full_sweep));
}

#[tokio::test]
async fn a_cancelled_run_claims_nothing() {
    let h = harness(&[ReconcileKind::Documents], 10, 100, None);
    h.source.insert(ReconcileKind::Documents, at(-1), "doc");
    let cancel = CancellationToken::new();
    cancel.cancel();

    let reports = h.reconciler.run_once(at(0), &cancel).await;

    assert!(reports.is_empty());
    assert!(h.publisher.ids().is_empty());
    assert_eq!(h.store.get(ReconcileKind::Documents), None);
}

#[tokio::test(start_paused = true)]
async fn the_loop_runs_at_start_and_then_every_interval_until_cancelled() {
    let h = harness(&[ReconcileKind::Documents], 10, 100, None);
    let Harness {
        source, reconciler, ..
    } = h;
    let cancel = CancellationToken::new();
    let driver = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(source.calls.lock().unwrap().len(), 1);
        tokio::time::sleep(Duration::from_secs(240)).await;
        assert_eq!(source.calls.lock().unwrap().len(), 3);
        cancel.cancel();
    };

    // The loop returns once cancelled; joining proves it stops.
    tokio::join!(reconciler.run(cancel.clone()), driver);
    assert_eq!(source.calls.lock().unwrap().len(), 3);
}

#[test]
fn every_kind_has_a_distinct_watermark_key() {
    let mut keys: Vec<_> = ReconcileKind::ALL.into_iter().map(watermark_key).collect();
    keys.push(full_sweep_key());
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), ReconcileKind::ALL.len() + 1);
}
