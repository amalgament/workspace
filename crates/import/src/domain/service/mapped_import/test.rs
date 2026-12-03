//! The whole flow against the real ledger: propose from a fake app, copy
//! with the deterministic copier, re-run, and resume after a crash.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use macro_db_migrator::MACRO_DB_MIGRATIONS;
use models_databases::{
    ColumnId, DatabaseOp, OpResult, RowId, RowsChange, RowsResult, TableId, TableVersion,
};
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::Notify;

use super::*;
use crate::domain::models::mapped::ledger_source;
use crate::domain::ports::mapped::{AppTool, MappingModelError};
use crate::domain::ports::{
    ImportedDocumentProperties, ImportedTaskProperties, NewDatabase, NotionLinks, SharedEntity,
    SourceDates, TeamMember, TrackerTaskRelations,
};
use crate::outbound::pg_import_repo::PgImportRepo;

const LIST: &str = "APP_LIST_TASKS";
const DELETE: &str = "APP_DELETE_TASKS";

/// An app with five tasks, served two to a page through a cursor. Can take
/// the run's lease away on its nth read, as another process adopting the
/// run while a page is slow.
#[derive(Default)]
struct App {
    reads: Mutex<Vec<(String, Value)>>,
    steal_on: Mutex<Option<(usize, PgPool, Uuid)>>,
    /// The connected account; a reconnect changes it.
    account: Mutex<Option<String>>,
}

#[async_trait::async_trait]
impl AppRecords for App {
    async fn tools(
        &self,
        _user: &MacroUserIdStr<'static>,
        _toolkit: &str,
    ) -> std::result::Result<Vec<AppTool>, AppReadError> {
        let schema = json!({ "properties": { "limit": {}, "cursor": {} } });
        Ok(vec![
            AppTool {
                slug: LIST.into(),
                description: "List tasks".into(),
                input_schema: schema.clone(),
                tags: vec![],
            },
            AppTool {
                slug: DELETE.into(),
                description: "Delete tasks".into(),
                input_schema: schema,
                tags: vec![],
            },
        ])
    }

    async fn account(
        &self,
        _user: &MacroUserIdStr<'static>,
        _toolkit: &str,
    ) -> std::result::Result<String, AppReadError> {
        Ok(self
            .account
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "ca_first".to_owned()))
    }

    async fn read(
        &self,
        _user: &MacroUserIdStr<'static>,
        _toolkit: &str,
        tool: &str,
        arguments: Value,
    ) -> std::result::Result<Value, AppReadError> {
        self.reads
            .lock()
            .unwrap()
            .push((tool.to_owned(), arguments.clone()));
        assert_eq!(tool, LIST, "only the listing is ever called");
        let read = self.reads.lock().unwrap().len();
        let steal = self.steal_on.lock().unwrap().clone();
        if let Some((on, pool, run)) = steal
            && on == read
        {
            sqlx::query!(
                "UPDATE import_mapped_run SET lease_owner = $2 WHERE id = $1",
                run,
                Uuid::now_v7(),
            )
            .execute(&pool)
            .await
            .unwrap();
        }
        let start: usize = arguments["cursor"]
            .as_str()
            .map_or(0, |cursor| cursor.parse().unwrap());
        let tasks: Vec<Value> = (start..(start + 2).min(5))
            .map(|index| json!({ "id": format!("t{index}"), "name": format!("Task {index}"), "state": "done", "site": format!("t{index}.example") }))
            .collect();
        let next = start + 2;
        Ok(if next < 5 {
            json!({ "data": { "items": tasks, "next_cursor": next.to_string() } })
        } else {
            json!({ "data": { "items": tasks } })
        })
    }
}

/// A model that answers one fixed mapping: tasks, or the target a test
/// asks for (`table`, `deal`, `company`).
#[derive(Default)]
struct Model {
    calls: AtomicUsize,
    table: std::sync::atomic::AtomicBool,
    target: Mutex<Option<&'static str>>,
}

#[async_trait::async_trait]
impl MappingModel for Model {
    async fn propose(
        &self,
        _user: &MacroUserIdStr<'static>,
        _run_id: Uuid,
        _system: &str,
        _prompt: &str,
        _schema: Value,
    ) -> std::result::Result<Value, MappingModelError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match *self.target.lock().unwrap() {
            Some("deal") => {
                return Ok(json!({
                    "resources": [{
                        "tool": LIST, "label": "Deals", "target": "deal", "key": "id",
                        "fields": [
                            { "source": "name", "target": "name", "type": "text" },
                            { "source": "site", "target": "company_domain", "type": "text" }
                        ]
                    }]
                }));
            }
            Some("company") => {
                return Ok(json!({
                    "resources": [{
                        "tool": LIST, "label": "Companies", "target": "company", "key": "id",
                        "fields": [
                            { "source": "name", "target": "name", "type": "text" },
                            { "source": "site", "target": "domain", "type": "text" }
                        ]
                    }]
                }));
            }
            _ => {}
        }
        if self.table.load(Ordering::SeqCst) {
            return Ok(json!({
                "resources": [{
                    "tool": LIST,
                    "label": "Tasks",
                    "target": "table",
                    "tableName": "Tasks",
                    "key": "id",
                    "fields": [
                        { "source": "name", "target": "title", "type": "text" },
                        { "source": "state", "target": "State", "type": "text" }
                    ]
                }]
            }));
        }
        Ok(json!({
            "resources": [{
                "tool": LIST,
                "label": "Tasks",
                "target": "task",
                "key": "id",
                "fields": [
                    { "source": "name", "target": "title", "type": "text" },
                    { "source": "state", "target": "status", "type": "text" }
                ]
            }]
        }))
    }
}

/// Tasks by id: creating an id that exists returns it, as the real writer
/// does. Can hang on its nth create, as a process that dies mid-page.
#[derive(Default)]
struct Writer {
    tasks: Mutex<HashMap<Uuid, String>>,
    creates: AtomicUsize,
    hang_on: Mutex<Option<usize>>,
    hung: Notify,
    /// Rows inserted, in order, by their title.
    rows: Mutex<Vec<String>>,
    inserts: AtomicUsize,
    hang_on_insert: Mutex<Option<usize>>,
    fail_insert_on: Mutex<Option<usize>>,
}

impl WorkspaceWriter for Writer {
    async fn create_tracker_project(
        &self,
        _: &MacroUserIdStr<'static>,
        id: Uuid,
        _: &str,
        _: &str,
        _: bool,
    ) -> anyhow::Result<Uuid> {
        Ok(id)
    }

    async fn create_tracker_task(
        &self,
        _: &MacroUserIdStr<'static>,
        id: Uuid,
        name: &str,
        _: &str,
        properties: &ImportedTaskProperties,
        _: bool,
    ) -> anyhow::Result<String> {
        let call = self.creates.fetch_add(1, Ordering::SeqCst) + 1;
        if *self.hang_on.lock().unwrap() == Some(call) {
            self.hung.notify_one();
            std::future::pending::<()>().await;
        }
        assert_eq!(properties.status.as_deref(), Some("Completed"));
        self.tasks
            .lock()
            .unwrap()
            .entry(id)
            .or_insert_with(|| name.to_owned());
        Ok(id.to_string())
    }

    async fn link_tracker_task(
        &self,
        _: &MacroUserIdStr<'static>,
        _: Uuid,
        _: &TrackerTaskRelations,
    ) -> anyhow::Result<()> {
        Ok(())
    }

    async fn create_folder(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &str,
        _: Option<Uuid>,
    ) -> anyhow::Result<Uuid> {
        Ok(Uuid::now_v7())
    }

    async fn folder_exists(&self, _: &MacroUserIdStr<'static>, _: Uuid) -> anyhow::Result<bool> {
        Ok(true)
    }

    async fn create_document(
        &self,
        _: &MacroUserIdStr<'static>,
        id: Uuid,
        _: &str,
        _: &str,
        _: &NotionLinks,
        _: &ImportedDocumentProperties,
        _: Option<Uuid>,
        _: Option<SourceDates>,
    ) -> anyhow::Result<String> {
        Ok(id.to_string())
    }

    async fn create_task(
        &self,
        _: &MacroUserIdStr<'static>,
        id: Uuid,
        _: &str,
        _: &str,
        _: &NotionLinks,
        _: &ImportedTaskProperties,
        _: Option<Uuid>,
        _: Option<SourceDates>,
    ) -> anyhow::Result<String> {
        Ok(id.to_string())
    }

    async fn create_database(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &str,
    ) -> anyhow::Result<NewDatabase> {
        Ok(NewDatabase {
            database_id: Uuid::now_v7(),
            table: TableId::from_uuid(Uuid::now_v7()),
            title_column: ColumnId::from_uuid(Uuid::now_v7()),
        })
    }

    async fn apply_database_ops(
        &self,
        _: &MacroUserIdStr<'static>,
        _: Uuid,
        ops: Vec<DatabaseOp>,
    ) -> anyhow::Result<Vec<OpResult>> {
        let mut results = Vec::new();
        for op in ops {
            let DatabaseOp::Rows {
                table,
                change: RowsChange::Insert { rows, .. },
            } = op
            else {
                continue;
            };
            let call = self.inserts.fetch_add(1, Ordering::SeqCst) + 1;
            if *self.fail_insert_on.lock().unwrap() == Some(call) {
                anyhow::bail!("the table refused the page");
            }
            if *self.hang_on_insert.lock().unwrap() == Some(call) {
                // The rows land, then the process dies before the ledger.
                self.rows
                    .lock()
                    .unwrap()
                    .extend(rows.iter().map(|cells| format!("{:?}", cells[0].value)));
                self.hung.notify_one();
                std::future::pending::<()>().await;
            }
            self.rows
                .lock()
                .unwrap()
                .extend(rows.iter().map(|cells| format!("{:?}", cells[0].value)));
            results.push(OpResult::Rows {
                table,
                table_version: TableVersion(1),
                change: RowsResult::Inserted {
                    rows: rows
                        .iter()
                        .map(|_| RowId::from_uuid(Uuid::now_v7()))
                        .collect(),
                },
            });
        }
        Ok(results)
    }

    async fn share_with_team(
        &self,
        _: &MacroUserIdStr<'static>,
        _: SharedEntity,
    ) -> anyhow::Result<()> {
        Ok(())
    }

    async fn team_members(&self, _: &MacroUserIdStr<'static>) -> anyhow::Result<Vec<TeamMember>> {
        Ok(Vec::new())
    }
}

/// A team CRM: companies by domain, and deal entries it can refuse.
#[derive(Default)]
struct Crm {
    refuse: std::sync::atomic::AtomicBool,
    /// Fail after the insert, as when reading the new entry back fails.
    fail: std::sync::atomic::AtomicBool,
    entries: AtomicUsize,
}

#[async_trait::async_trait]
impl CrmWriter for Crm {
    async fn record_do_not_contact(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &str,
        _: &import_crm::model::DoNotContact,
    ) -> std::result::Result<(), crate::domain::ports::CrmWriteError> {
        unreachable!("mapped imports carry no do-not-contact")
    }

    async fn teammate_emails(&self, _: &MacroUserIdStr<'static>) -> anyhow::Result<Vec<String>> {
        Ok(Vec::new())
    }

    async fn create_pipeline(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &crate::domain::ports::NewCrmPipeline,
    ) -> std::result::Result<Uuid, crate::domain::ports::CrmWriteError> {
        Ok(Uuid::now_v7())
    }

    async fn company_domains(
        &self,
        _: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<HashMap<String, Uuid>> {
        Ok(HashMap::new())
    }

    async fn create_company(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &str,
        domain: &str,
    ) -> std::result::Result<Uuid, crate::domain::ports::CrmWriteError> {
        Ok(Uuid::new_v5(&Uuid::nil(), domain.as_bytes()))
    }

    async fn contact(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &str,
        email: &str,
        _: Uuid,
    ) -> std::result::Result<Uuid, crate::domain::ports::CrmWriteError> {
        Ok(Uuid::new_v5(&Uuid::nil(), email.as_bytes()))
    }

    async fn set_contact_properties(
        &self,
        _: &MacroUserIdStr<'static>,
        _: Uuid,
        _: &[(String, String)],
    ) -> std::result::Result<(), crate::domain::ports::CrmWriteError> {
        Ok(())
    }

    async fn add_entry(
        &self,
        _: &MacroUserIdStr<'static>,
        _: Uuid,
        _: crate::domain::ports::CrmEntryRecord,
        _: &[(String, String)],
        _: bool,
    ) -> std::result::Result<Option<String>, crate::domain::ports::CrmWriteError> {
        if self.refuse.load(Ordering::SeqCst) {
            return Err(crate::domain::ports::CrmWriteError::Refused(
                "the pipeline has no such stage".into(),
            ));
        }
        self.entries.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) {
            return Err(crate::domain::ports::CrmWriteError::Failed(
                anyhow::anyhow!("reading the entry back failed"),
            ));
        }
        Ok(Some(Uuid::now_v7().to_string()))
    }
}

struct Harness {
    pool: PgPool,
    app: Arc<App>,
    model: Arc<Model>,
    writer: Arc<Writer>,
    engine: Arc<MappedEngine<Writer>>,
}

fn harness(pool: &PgPool) -> Harness {
    harness_with(
        pool,
        Limits::default(),
        Arc::new(PgImportRepo::new(pool.clone())),
    )
}

fn harness_with(pool: &PgPool, limits: Limits, repo: Arc<dyn MappedImportRepo>) -> Harness {
    build(pool, limits, repo, None)
}

fn harness_crm(pool: &PgPool, crm: Arc<Crm>) -> Harness {
    build(
        pool,
        Limits::default(),
        Arc::new(PgImportRepo::new(pool.clone())),
        Some(crm),
    )
}

fn build(
    pool: &PgPool,
    limits: Limits,
    repo: Arc<dyn MappedImportRepo>,
    crm: Option<Arc<Crm>>,
) -> Harness {
    let app = Arc::new(App::default());
    let model = Arc::new(Model::default());
    let writer = Arc::new(Writer::default());
    let engine = Arc::new(MappedEngine {
        records: app.clone(),
        repo,
        model: model.clone(),
        writer: write::RecordWriter {
            workspace: writer.clone(),
            crm: crm.map(|crm| crm as Arc<dyn CrmWriter>),
        },
        jobs: WorkspaceJobs::new(),
        notifier: None,
        limits,
        purchases: None,
    });
    Harness {
        pool: pool.clone(),
        app,
        model,
        writer,
        engine,
    }
}

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|owner@example.com".to_owned()).unwrap()
}

impl Harness {
    /// Approve run `id` as if its review were submitted: the review row
    /// itself belongs to the harness, so the run is moved directly.
    async fn approve(&self, id: Uuid) -> MappedRun {
        sqlx::query!(
            "UPDATE import_mapped_run SET status = 'copying', lease_owner = $2,
                 lease_expires_at = NOW() + INTERVAL '5 minutes'
             WHERE id = $1",
            id,
            self.engine.jobs.instance,
        )
        .execute(&self.pool)
        .await
        .unwrap();
        self.engine.repo.get(&user(), id).await.unwrap().unwrap()
    }

    /// Propose and approve an import of the fake app.
    async fn approved(&self) -> MappedRun {
        let report = self
            .engine
            .propose_mapped_import(&user(), "someapp")
            .await
            .unwrap();
        self.approve(report.id).await
    }

    /// Let `run`'s lease lapse and adopt it, as the sweeper would.
    async fn adopt(&self, run: Uuid) -> MappedRun {
        sqlx::query!(
            "UPDATE import_mapped_run SET lease_expires_at = NOW() - INTERVAL '1 second' WHERE id = $1",
            run
        )
        .execute(&self.pool)
        .await
        .unwrap();
        let mut adopted = self
            .engine
            .repo
            .adopt_stalled(self.engine.jobs.instance, LEASE, Some(&user()), 1)
            .await
            .unwrap();
        assert_eq!(adopted.len(), 1);
        adopted.remove(0)
    }

    async fn ledger(&self) -> Vec<String> {
        let user = user();
        sqlx::query_scalar!(
            "SELECT foreign_id FROM import_entity WHERE user_id = $1 AND source = $2
             ORDER BY foreign_id",
            user.as_ref(),
            ledger_source("someapp"),
        )
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }
}

/// Proposing reads one sample page, asks the model once, and estimates
/// the copy; copying writes every record once and records it; a second
/// run reads again but adds nothing.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn copies_every_record_once_and_a_rerun_adds_nothing(pool: PgPool) {
    let harness = harness(&pool);
    let report = harness
        .engine
        .propose_mapped_import(&user(), "someapp")
        .await
        .unwrap();
    assert_eq!(report.status, MappedRunStatus::Proposed);
    assert_eq!(harness.model.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        *harness.app.reads.lock().unwrap(),
        vec![(LIST.to_owned(), json!({ "limit": SAMPLE_SIZE }))]
    );
    assert_eq!(report.total_records, 2);
    assert!(report.at_least, "a sample with a next page is only a floor");
    assert_eq!(report.total_calls, 1);

    let run = harness.approve(report.id).await;
    copy::run(&harness.engine, run).await;

    let done = harness.engine.report(&user(), report.id).await.unwrap();
    assert_eq!(done.status, MappedRunStatus::Completed);
    assert_eq!(done.progress[0].copied, 5);
    assert_eq!(done.progress[0].calls, 3);
    assert_eq!(harness.writer.tasks.lock().unwrap().len(), 5);
    assert_eq!(
        harness.ledger().await,
        vec![
            "APP_LIST_TASKS:t0",
            "APP_LIST_TASKS:t1",
            "APP_LIST_TASKS:t2",
            "APP_LIST_TASKS:t3",
            "APP_LIST_TASKS:t4"
        ]
    );

    // The same import again: every record is in the ledger already.
    let again = harness
        .engine
        .propose_mapped_import(&user(), "someapp")
        .await
        .unwrap();
    let run = harness.approve(again.id).await;
    copy::run(&harness.engine, run).await;

    let rerun = harness.engine.report(&user(), again.id).await.unwrap();
    assert_eq!(rerun.status, MappedRunStatus::Completed);
    assert_eq!(rerun.progress[0].copied, 0);
    assert_eq!(rerun.progress[0].skipped, 5);
    assert_eq!(harness.writer.creates.load(Ordering::SeqCst), 5);
    assert_eq!(harness.ledger().await.len(), 5);
}

/// A copy that dies mid-page, after writing a record but before saving the
/// page, resumes from its last saved page once its lease lapses: the
/// record written twice keeps one copy (its id is stable), and the ledger
/// holds every record once.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn resumes_after_a_crash_without_duplicates(pool: PgPool) {
    let harness = harness(&pool);
    let report = harness
        .engine
        .propose_mapped_import(&user(), "someapp")
        .await
        .unwrap();
    let run = harness.approve(report.id).await;
    // Page one (t0, t1) is saved; the process dies writing t3, after t2.
    *harness.writer.hang_on.lock().unwrap() = Some(4);
    tokio::select! {
        () = copy::run(&harness.engine, run) => panic!("the copy should not finish"),
        () = harness.writer.hung.notified() => {}
    }
    assert_eq!(harness.ledger().await.len(), 2);
    *harness.writer.hang_on.lock().unwrap() = None;

    sqlx::query!(
        "UPDATE import_mapped_run SET lease_expires_at = NOW() - INTERVAL '1 second' WHERE id = $1",
        report.id
    )
    .execute(&pool)
    .await
    .unwrap();
    let adopted = harness
        .engine
        .repo
        .adopt_stalled(harness.engine.jobs.instance, LEASE, Some(&user()), 1)
        .await
        .unwrap();
    assert_eq!(adopted.len(), 1);
    assert_eq!(
        adopted[0].progress[0].pages, 1,
        "resumes after the saved page"
    );
    copy::run(&harness.engine, adopted.into_iter().next().unwrap()).await;

    let done = harness.engine.report(&user(), report.id).await.unwrap();
    assert_eq!(done.status, MappedRunStatus::Completed);
    assert_eq!(harness.writer.tasks.lock().unwrap().len(), 5);
    // t2 was written again under the same id; t3 was never finished first.
    assert_eq!(harness.writer.creates.load(Ordering::SeqCst), 7);
    assert_eq!(harness.ledger().await.len(), 5);
}

/// A model answer that targets something unknown is rejected, and nothing
/// is stored.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_rejected_mapping_is_not_stored(pool: PgPool) {
    struct Wrong;
    #[async_trait::async_trait]
    impl MappingModel for Wrong {
        async fn propose(
            &self,
            _: &MacroUserIdStr<'static>,
            _: Uuid,
            _: &str,
            _: &str,
            _: Value,
        ) -> std::result::Result<Value, MappingModelError> {
            Ok(json!({ "resources": [{
                "tool": DELETE, "label": "Tasks", "target": "task", "key": "id",
                "fields": [{ "source": "name", "target": "title", "type": "text" }]
            }] }))
        }
    }
    let harness = harness(&pool);
    let engine = Arc::new(MappedEngine {
        records: harness.app.clone(),
        repo: Arc::new(PgImportRepo::new(pool.clone())),
        model: Arc::new(Wrong),
        writer: write::RecordWriter {
            workspace: harness.writer.clone(),
            crm: None,
        },
        jobs: WorkspaceJobs::new(),
        notifier: None,
        limits: Limits::default(),
        purchases: None,
    });

    let error = engine
        .propose_mapped_import(&user(), "someapp")
        .await
        .unwrap_err();

    assert!(matches!(error, ImportError::MappingRejected(_)), "{error}");
    let stored = sqlx::query_scalar!("SELECT COUNT(*) FROM import_mapped_run")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored, Some(0));
}

/// An app with its own importer is sent there, before any read.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn apps_with_their_own_importer_are_refused(pool: PgPool) {
    let harness = harness(&pool);
    let error = harness
        .engine
        .propose_mapped_import(&user(), "hubspot")
        .await
        .unwrap_err();
    assert!(matches!(error, ImportError::NotReady(_)));
    assert!(harness.app.reads.lock().unwrap().is_empty());
}

/// A copy whose lease another process took while a page was being read
/// writes nothing more: the page read after the takeover is not written,
/// and the run is left to its new holder.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_copy_that_lost_its_lease_writes_nothing_more(pool: PgPool) {
    let harness = harness(&pool);
    let run = harness.approved().await;
    // Read 1 is the proposal's sample, 2 the first page; the lease goes on 3.
    *harness.app.steal_on.lock().unwrap() = Some((3, pool.clone(), run.id));

    copy::run(&harness.engine, run.clone()).await;

    assert_eq!(harness.writer.tasks.lock().unwrap().len(), 2);
    assert_eq!(harness.ledger().await.len(), 2);
    let report = harness.engine.report(&user(), run.id).await.unwrap();
    assert_eq!(
        report.status,
        MappedRunStatus::Copying,
        "left to its new holder"
    );
}

/// A page larger than the room left under the cap is cut to it, and the
/// resource ends there, marked capped.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_page_is_cut_to_the_cap(pool: PgPool) {
    let limits = Limits {
        records_per_resource: 3,
        ..Limits::default()
    };
    let harness = harness_with(&pool, limits, Arc::new(PgImportRepo::new(pool.clone())));
    let run = harness.approved().await;

    copy::run(&harness.engine, run.clone()).await;

    let report = harness.engine.report(&user(), run.id).await.unwrap();
    assert_eq!(report.status, MappedRunStatus::Completed);
    assert_eq!(report.progress[0].read, 3);
    assert_eq!(report.progress[0].copied, 3);
    assert!(report.progress[0].capped);
    assert_eq!(harness.ledger().await.len(), 3);
}

/// Table rows take no id of ours: a page is recorded as pending before it
/// is inserted, so a copy that dies after inserting it, before saving it,
/// skips it on resume instead of inserting it twice, and reports it.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn table_rows_are_never_inserted_twice(pool: PgPool) {
    let harness = harness(&pool);
    harness.model.table.store(true, Ordering::SeqCst);
    let run = harness.approved().await;
    *harness.writer.hang_on_insert.lock().unwrap() = Some(2);
    tokio::select! {
        () = copy::run(&harness.engine, run.clone()) => panic!("the copy should not finish"),
        () = harness.writer.hung.notified() => {}
    }
    *harness.writer.hang_on_insert.lock().unwrap() = None;

    let adopted = harness.adopt(run.id).await;
    copy::run(&harness.engine, adopted).await;

    let rows = harness.writer.rows.lock().unwrap().clone();
    assert_eq!(rows.len(), 5, "every row inserted once: {rows:?}");
    let report = harness.engine.report(&user(), run.id).await.unwrap();
    assert_eq!(report.status, MappedRunStatus::Completed);
    assert_eq!(report.progress[0].unconfirmed, 2);
    assert_eq!(harness.ledger().await.len(), 5);
}

/// Imports stop at the connection's daily call cap, proposal included, and
/// what was copied stays.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn copies_stop_at_the_daily_call_cap(pool: PgPool) {
    let limits = Limits {
        daily_calls: 3,
        ..Limits::default()
    };
    let harness = harness_with(&pool, limits, Arc::new(PgImportRepo::new(pool.clone())));
    let run = harness.approved().await;

    copy::run(&harness.engine, run.clone()).await;

    let report = harness.engine.report(&user(), run.id).await.unwrap();
    assert_eq!(report.status, MappedRunStatus::Failed);
    assert!(report.error.unwrap().contains("daily import limit"));
    assert_eq!(harness.app.reads.lock().unwrap().len(), 3);
    assert_eq!(harness.ledger().await.len(), 4);
}

/// A repository whose page saves always fail, as when the ledger refuses a
/// record.
struct FailingSaves(PgImportRepo);

#[async_trait::async_trait]
impl MappedImportRepo for FailingSaves {
    async fn insert_proposed(&self, run: &MappedRun) -> Result<()> {
        self.0.insert_proposed(run).await
    }
    async fn get(&self, user: &MacroUserIdStr<'static>, id: Uuid) -> Result<Option<MappedRun>> {
        self.0.get(user, id).await
    }
    async fn attach_review(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        review: Uuid,
    ) -> Result<bool> {
        self.0.attach_review(user, id, review).await
    }
    async fn start_copy(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        review: Uuid,
        owner: Uuid,
        lease: Duration,
    ) -> Result<StartCopy> {
        self.0.start_copy(user, id, review, owner, lease).await
    }
    async fn save_progress(
        &self,
        id: Uuid,
        owner: Uuid,
        lease: Duration,
        progress: &[crate::domain::models::mapped::ResourceProgress],
        root_folder_id: Option<Uuid>,
        records: &[crate::domain::ports::mapped::MappedLedgerRecord],
    ) -> Result<bool> {
        if records.is_empty() {
            return self
                .0
                .save_progress(id, owner, lease, progress, root_folder_id, records)
                .await;
        }
        Err(ImportError::Other(anyhow::anyhow!(
            "the ledger refused a record"
        )))
    }
    async fn renew_lease(&self, id: Uuid, owner: Uuid, lease: Duration) -> Result<bool> {
        self.0.renew_lease(id, owner, lease).await
    }
    async fn release_pending(&self, id: Uuid, owner: Uuid, foreign_ids: &[String]) -> Result<()> {
        self.0.release_pending(id, owner, foreign_ids).await
    }
    async fn finish(
        &self,
        id: Uuid,
        owner: Uuid,
        status: MappedRunStatus,
        error: Option<&str>,
    ) -> Result<()> {
        self.0.finish(id, owner, status, error).await
    }
    async fn cancel(&self, user: &MacroUserIdStr<'static>, id: Uuid) -> Result<bool> {
        self.0.cancel(user, id).await
    }
    async fn adopt_stalled(
        &self,
        owner: Uuid,
        lease: Duration,
        user: Option<&MacroUserIdStr<'static>>,
        limit: i64,
    ) -> Result<Vec<MappedRun>> {
        self.0.adopt_stalled(owner, lease, user, limit).await
    }
    async fn imported(
        &self,
        user: &MacroUserIdStr<'static>,
        source: &str,
        foreign_ids: &[String],
        team_account: Option<&str>,
    ) -> Result<std::collections::HashMap<String, crate::domain::ports::mapped::LedgerState>> {
        self.0
            .imported(user, source, foreign_ids, team_account)
            .await
    }
    async fn mark_pending(
        &self,
        id: Uuid,
        owner: Uuid,
        records: &[crate::domain::ports::mapped::PendingRecord],
    ) -> Result<bool> {
        self.0.mark_pending(id, owner, records).await
    }
    async fn reserve_call(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &str,
        cap: u64,
        run: Option<uuid::Uuid>,
        limits: crate::domain::models::calls::CallLimits,
    ) -> Result<crate::domain::models::calls::ImportCall> {
        self.0.reserve_call(user, toolkit, cap, run, limits).await
    }
    async fn release_unconfirmed(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &str,
    ) -> Result<Option<u64>> {
        self.0.release_unconfirmed(user, toolkit).await
    }
}

/// A page whose save keeps failing fails the run instead of leaving it for
/// adoption, which would copy the same page again each time.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_save_that_keeps_failing_fails_the_run(pool: PgPool) {
    let harness = harness_with(
        &pool,
        Limits::default(),
        Arc::new(FailingSaves(PgImportRepo::new(pool.clone()))),
    );
    let run = harness.approved().await;

    copy::run(&harness.engine, run.clone()).await;

    let report = harness.engine.report(&user(), run.id).await.unwrap();
    assert_eq!(report.status, MappedRunStatus::Failed);
    assert!(report.error.unwrap().contains("could not be saved"));
}

/// A page the table definitely refused leaves nothing pending: the run
/// reports it failed, and the next run writes it.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_refused_page_of_rows_is_retried_by_the_next_run(pool: PgPool) {
    let harness = harness(&pool);
    harness.model.table.store(true, Ordering::SeqCst);
    *harness.writer.fail_insert_on.lock().unwrap() = Some(2);
    let first = harness.approved().await;

    copy::run(&harness.engine, first.clone()).await;

    let report = harness.engine.report(&user(), first.id).await.unwrap();
    assert_eq!(report.status, MappedRunStatus::Completed);
    assert_eq!(report.progress[0].failed, 2);
    assert_eq!(report.progress[0].unconfirmed, 0);
    assert_eq!(harness.ledger().await.len(), 3, "nothing left pending");

    *harness.writer.fail_insert_on.lock().unwrap() = None;
    let second = harness.approved().await;
    copy::run(&harness.engine, second.clone()).await;

    let rerun = harness.engine.report(&user(), second.id).await.unwrap();
    assert_eq!(rerun.progress[0].copied, 2);
    assert_eq!(rerun.progress[0].unconfirmed, 0);
    assert_eq!(harness.writer.rows.lock().unwrap().len(), 5);
    assert_eq!(harness.ledger().await.len(), 5);
}

/// A deal the CRM refused (before writing anything) leaves nothing
/// pending, and the next run adds it.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_refused_deal_is_retried(pool: PgPool) {
    let crm = Arc::new(Crm::default());
    let harness = harness_crm(&pool, crm.clone());
    *harness.model.target.lock().unwrap() = Some("deal");
    crm.refuse.store(true, Ordering::SeqCst);
    let first = harness.approved().await;

    copy::run(&harness.engine, first.clone()).await;

    let report = harness.engine.report(&user(), first.id).await.unwrap();
    assert_eq!(report.progress[0].failed, 5);
    assert!(harness.ledger().await.is_empty(), "nothing left pending");

    crm.refuse.store(false, Ordering::SeqCst);
    let second = harness.approved().await;
    copy::run(&harness.engine, second.clone()).await;

    assert_eq!(crm.entries.load(Ordering::SeqCst), 5);
    assert_eq!(harness.ledger().await.len(), 5);
}

/// A deal whose write failed after the CRM may have inserted it stays
/// pending: the next run reports it to check and never adds it again.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_deal_that_may_exist_is_never_added_twice(pool: PgPool) {
    let crm = Arc::new(Crm::default());
    let harness = harness_crm(&pool, crm.clone());
    *harness.model.target.lock().unwrap() = Some("deal");
    crm.fail.store(true, Ordering::SeqCst);
    let first = harness.approved().await;

    copy::run(&harness.engine, first.clone()).await;
    crm.fail.store(false, Ordering::SeqCst);
    let second = harness.approved().await;
    copy::run(&harness.engine, second.clone()).await;

    let rerun = harness.engine.report(&user(), second.id).await.unwrap();
    assert_eq!(rerun.progress[0].unconfirmed, 5);
    assert_eq!(rerun.progress[0].copied, 0);
    assert_eq!(crm.entries.load(Ordering::SeqCst), 5, "each added once");
}

/// Reconnecting the app issues a new account id; the person's own deals
/// are still recognised, so nothing is added twice.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_reconnect_does_not_duplicate_deals(pool: PgPool) {
    let crm = Arc::new(Crm::default());
    let harness = harness_crm(&pool, crm.clone());
    *harness.model.target.lock().unwrap() = Some("deal");
    let first = harness.approved().await;
    copy::run(&harness.engine, first.clone()).await;
    assert_eq!(crm.entries.load(Ordering::SeqCst), 5);

    *harness.app.account.lock().unwrap() = Some("ca_reconnected".to_owned());
    let second = harness.approved().await;
    copy::run(&harness.engine, second.clone()).await;

    let rerun = harness.engine.report(&user(), second.id).await.unwrap();
    assert_eq!(rerun.progress[0].skipped, 5);
    assert_eq!(crm.entries.load(Ordering::SeqCst), 5, "no deal added twice");
    assert_eq!(harness.ledger().await.len(), 5);
}

/// Records a crash left to check stay put until the person asks to retry
/// them; then the next run writes them again.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn the_person_can_retry_records_left_to_check(pool: PgPool) {
    let harness = harness(&pool);
    harness.model.table.store(true, Ordering::SeqCst);
    let run = harness.approved().await;
    *harness.writer.hang_on_insert.lock().unwrap() = Some(2);
    tokio::select! {
        () = copy::run(&harness.engine, run.clone()) => panic!("the copy should not finish"),
        () = harness.writer.hung.notified() => {}
    }
    *harness.writer.hang_on_insert.lock().unwrap() = None;
    let adopted = harness.adopt(run.id).await;
    copy::run(&harness.engine, adopted).await;
    let left = harness.engine.report(&user(), run.id).await.unwrap();
    assert_eq!(left.progress[0].unconfirmed, 2);

    harness
        .engine
        .retry_unconfirmed(&user(), run.id)
        .await
        .unwrap();
    let again = harness.approved().await;
    copy::run(&harness.engine, again.clone()).await;

    let rerun = harness.engine.report(&user(), again.id).await.unwrap();
    assert_eq!(rerun.progress[0].unconfirmed, 0);
    assert_eq!(rerun.progress[0].copied, 2);
    assert_eq!(harness.ledger().await.len(), 5);
    // The page the crash wrote is written again, as the person was warned.
    assert_eq!(harness.writer.rows.lock().unwrap().len(), 7);
}
