//! One-click imports end to end against the real ledger: a fake Notion,
//! Linear and Jira workspace planned and written with no decision model,
//! re-run to add only what is new, scoped to the importing person, with a
//! single bad object recorded without stopping the rest.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{TimeZone, Utc};
use futures::FutureExt;
use futures::future::BoxFuture;
use import_notion::domain::model::{
    NotionDataSource, NotionId, NotionOption, NotionPage, NotionParent, NotionPropertyKind,
    NotionPropertySchema, NotionUser, NotionValue, PageMarkdown, Paged, SearchHit, SearchObject,
};
use import_notion::domain::ports::{NotionApi, NotionError};
use import_tracker::domain::model::{
    Group, GroupKind, Inventory, Issue, ObjectId, TrackerConnections, TrackerError,
};
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::cowlike::CowLike;
use models_databases::{
    CellValue, ColumnId, DatabaseOp, OpResult, RowId, RowsChange, RowsResult, TableId, TableVersion,
};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use uuid::Uuid;

use super::*;
use crate::domain::models::{
    ImportEntity, ImportSource, ImportStatus, ImportTargetReservation, Initiator,
};
use crate::domain::ports::{
    ImportedDocumentProperties, ImportedTaskProperties, NewDatabase, NotionLinks, SharedEntity,
    SourceDates, TeamMember, TrackerTaskRelations,
};
use crate::domain::service::notion_workspace::triage::{DecisionModel, TriageItem, Verdict};
use crate::domain::service::test::admission::NoConnector;
use crate::domain::service::{ImportServiceImpl, WorkspaceImporter};
use crate::outbound::pg_import_repo::PgImportRepo;

mod crm;

/// Fails, and counts, every time it is asked: a one-click import must never
/// ask a model anything.
#[derive(Default)]
struct NoModel {
    calls: AtomicUsize,
}

impl DecisionModel for NoModel {
    fn decide_batch<'a>(
        &'a self,
        _: &'a [TriageItem],
        _: ImportSource,
        _: NotionSharing,
        _: ai_usage::UsageContext,
    ) -> BoxFuture<'a, anyhow::Result<Vec<Verdict>>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        async { anyhow::bail!("the decision model was called") }.boxed()
    }
}

fn notion_id(hex: char) -> NotionId {
    NotionId::parse(&hex.to_string().repeat(32)).unwrap()
}

fn notion_page(hex: char, title: &str, parent: NotionParent) -> NotionPage {
    NotionPage {
        id: notion_id(hex),
        title: title.to_string(),
        url: notion_id(hex).url(),
        parent,
        last_edited: Utc.with_ymd_and_hms(2025, 2, 1, 0, 0, 0).unwrap(),
        created: Utc.with_ymd_and_hms(2025, 1, 1, 0, 0, 0).unwrap(),
        in_trash: false,
        properties: BTreeMap::new(),
    }
}

/// A Notion workspace: a handbook page with two pages under it (one whose
/// copy fails), and a tasks database with two rows, one assigned to a
/// Notion member whose email is a teammate's.
struct Workspace {
    pages: Mutex<Vec<NotionPage>>,
    source: NotionDataSource,
}

impl Workspace {
    fn new() -> Self {
        let mut first = notion_page(
            '1',
            "Write the brief",
            NotionParent::DataSource {
                data_source: notion_id('d'),
                database: notion_id('c'),
            },
        );
        first
            .properties
            .insert("Status".into(), NotionValue::Option("Doing".into()));
        first
            .properties
            .insert("Owner".into(), NotionValue::People(vec![notion_id('9')]));
        let mut second = notion_page(
            '2',
            "Ship it",
            NotionParent::DataSource {
                data_source: notion_id('d'),
                database: notion_id('c'),
            },
        );
        second
            .properties
            .insert("Status".into(), NotionValue::Option("Done".into()));
        Self {
            pages: Mutex::new(vec![
                notion_page('a', "Handbook", NotionParent::Workspace),
                notion_page('b', "Onboarding", NotionParent::Page { id: notion_id('a') }),
                notion_page('e', "Broken", NotionParent::Page { id: notion_id('a') }),
                first,
                second,
            ]),
            source: NotionDataSource {
                id: notion_id('d'),
                database_id: notion_id('c'),
                title: "Projects".into(),
                database_parent: NotionParent::Workspace,
                in_trash: false,
                properties: vec![
                    NotionPropertySchema {
                        id: "title".into(),
                        name: "Name".into(),
                        kind: NotionPropertyKind::Title,
                    },
                    NotionPropertySchema {
                        id: "status".into(),
                        name: "Status".into(),
                        kind: NotionPropertyKind::Select {
                            options: ["Doing", "Done"]
                                .into_iter()
                                .map(|name| NotionOption {
                                    id: name.to_lowercase(),
                                    name: name.into(),
                                    color: "blue".into(),
                                })
                                .collect(),
                        },
                    },
                    NotionPropertySchema {
                        id: "owner".into(),
                        name: "Owner".into(),
                        kind: NotionPropertyKind::People,
                    },
                ],
            },
        }
    }
}

#[derive(Clone)]
struct Notion(Arc<Workspace>);

impl NotionApi for Notion {
    async fn search(
        &self,
        object: SearchObject,
        _: Option<String>,
    ) -> std::result::Result<Paged<SearchHit>, NotionError> {
        let results = match object {
            SearchObject::Page => self
                .0
                .pages
                .lock()
                .unwrap()
                .iter()
                .cloned()
                .map(SearchHit::Page)
                .collect(),
            SearchObject::DataSource => vec![SearchHit::DataSource(self.0.source.clone())],
        };
        Ok(Paged {
            results,
            next_cursor: None,
        })
    }

    async fn page(&self, id: &NotionId) -> std::result::Result<NotionPage, NotionError> {
        self.0
            .pages
            .lock()
            .unwrap()
            .iter()
            .find(|page| &page.id == id)
            .cloned()
            .ok_or(NotionError::NotFound)
    }

    async fn page_markdown(&self, id: &NotionId) -> std::result::Result<PageMarkdown, NotionError> {
        Ok(PageMarkdown {
            markdown: format!("Body of {id}"),
            unknown_block_ids: Vec::new(),
        })
    }

    async fn data_source(
        &self,
        _: &NotionId,
    ) -> std::result::Result<NotionDataSource, NotionError> {
        Ok(self.0.source.clone())
    }

    async fn database_sources(
        &self,
        _: &NotionId,
    ) -> std::result::Result<Vec<NotionId>, NotionError> {
        Ok(vec![notion_id('d')])
    }

    async fn query_data_source(
        &self,
        _: &NotionId,
        _: Option<String>,
    ) -> std::result::Result<import_notion::domain::model::RowsPage, NotionError> {
        Ok(import_notion::domain::model::RowsPage {
            rows: self
                .0
                .pages
                .lock()
                .unwrap()
                .iter()
                .filter(|page| matches!(page.parent, NotionParent::DataSource { .. }))
                .cloned()
                .collect(),
            next: import_notion::domain::model::RowsNext::End,
        })
    }

    async fn users(
        &self,
        _: Option<String>,
    ) -> std::result::Result<Paged<NotionUser>, NotionError> {
        Ok(Paged {
            results: vec![NotionUser {
                id: notion_id('9'),
                name: Some("Ada".into()),
                email: Some("one-click-ada@example.com".into()),
            }],
            next_cursor: None,
        })
    }
}

impl NotionConnections for Notion {
    type Api = Notion;

    async fn for_user(
        &self,
        _: &MacroUserIdStr<'static>,
    ) -> std::result::Result<Option<Notion>, NotionError> {
        Ok(Some(self.clone()))
    }
}

/// A Linear or Jira workspace, read whole on every inventory.
struct Tracker(Mutex<Inventory>);

#[async_trait::async_trait]
impl TrackerConnections for Tracker {
    async fn inventory(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &(dyn Fn(usize, usize) + Send + Sync),
    ) -> std::result::Result<Inventory, TrackerError> {
        Ok(self.0.lock().unwrap().clone())
    }
}

fn object(id: &str) -> ObjectId {
    ObjectId::parse(id).unwrap()
}

fn issue(id: &str, title: &str) -> Issue {
    Issue {
        id: object(id),
        identifier: id.to_uppercase(),
        title: title.into(),
        description: format!("About {title}"),
        status: "In Review".into(),
        status_category: "started".into(),
        issue_type: Some("Bug".into()),
        priority: Some("High".into()),
        assignee_email: None,
        due_date: None,
        labels: Vec::new(),
        estimate: Some(3.0),
        parent: None,
        group: Some(object("launch")),
        team: Some(object("eng")),
        cycle: None,
        url: format!("https://tracker.test/{id}"),
        comments: Vec::new(),
    }
}

/// A team with a project holding three issues: one assigned to a teammate
/// with labels and a due date, a sub-issue assigned to someone outside the
/// team, and one whose copy fails.
fn tracker_workspace() -> Inventory {
    let group = |id: &str, title: &str, kind: GroupKind| Group {
        id: object(id),
        title: title.into(),
        kind,
        parent: None,
        url: None,
        description: Some(format!("{title} description")),
    };
    let mut lead = issue("t-1", "Plan the launch");
    lead.assignee_email = Some("one-click-ada@example.com".into());
    lead.labels = vec!["launch".into(), "q3".into()];
    lead.due_date = Some("2025-09-30".into());
    let mut sub = issue("t-2", "Draft the post");
    sub.parent = Some(object("t-1"));
    sub.assignee_email = Some("contractor@elsewhere.test".into());
    Inventory {
        groups: vec![
            group("eng", "Engineering", GroupKind::Team),
            group("launch", "Launch", GroupKind::Project),
        ],
        issues: vec![lead, sub, issue("t-3", "Broken")],
        ..Inventory::default()
    }
}

/// Records what an import writes. Anything titled "Broken" fails, as one
/// object a provider or Macro refuses.
#[derive(Default)]
struct Writer {
    folders: Mutex<Vec<(Uuid, String, Option<Uuid>)>>,
    documents: Mutex<Vec<(Uuid, String, Option<Uuid>)>>,
    databases: Mutex<Vec<String>>,
    inserted_rows: AtomicUsize,
    /// The text cells of every inserted row, in order.
    row_texts: Mutex<Vec<Vec<String>>>,
    projects: Mutex<Vec<(Uuid, String, bool)>>,
    tasks: Mutex<Vec<(Uuid, String, String, ImportedTaskProperties)>>,
    links: Mutex<Vec<(Uuid, TrackerTaskRelations)>>,
    shares: Mutex<Vec<SharedEntity>>,
    members: Vec<TeamMember>,
}

impl WorkspaceWriter for Writer {
    async fn create_tracker_project(
        &self,
        _: &MacroUserIdStr<'static>,
        id: Uuid,
        name: &str,
        _: &str,
        shared: bool,
    ) -> anyhow::Result<Uuid> {
        self.projects
            .lock()
            .unwrap()
            .push((id, name.to_string(), shared));
        Ok(id)
    }

    async fn create_tracker_task(
        &self,
        _: &MacroUserIdStr<'static>,
        id: Uuid,
        name: &str,
        markdown: &str,
        properties: &ImportedTaskProperties,
        _: bool,
    ) -> anyhow::Result<String> {
        if name == "Broken" {
            anyhow::bail!("the task was refused");
        }
        self.tasks.lock().unwrap().push((
            id,
            name.to_string(),
            markdown.to_string(),
            properties.clone(),
        ));
        Ok(id.to_string())
    }

    async fn link_tracker_task(
        &self,
        _: &MacroUserIdStr<'static>,
        id: Uuid,
        relations: &TrackerTaskRelations,
    ) -> anyhow::Result<()> {
        self.links.lock().unwrap().push((id, relations.clone()));
        Ok(())
    }

    async fn create_folder(
        &self,
        _: &MacroUserIdStr<'static>,
        name: &str,
        parent: Option<Uuid>,
    ) -> anyhow::Result<Uuid> {
        let id = Uuid::now_v7();
        self.folders
            .lock()
            .unwrap()
            .push((id, name.to_string(), parent));
        Ok(id)
    }

    async fn folder_exists(&self, _: &MacroUserIdStr<'static>, _: Uuid) -> anyhow::Result<bool> {
        Ok(true)
    }

    async fn share_with_team(
        &self,
        _: &MacroUserIdStr<'static>,
        entity: SharedEntity,
    ) -> anyhow::Result<()> {
        self.shares.lock().unwrap().push(entity);
        Ok(())
    }

    async fn create_document(
        &self,
        _: &MacroUserIdStr<'static>,
        id: Uuid,
        name: &str,
        _: &str,
        _: &NotionLinks,
        _: &ImportedDocumentProperties,
        folder: Option<Uuid>,
        _: Option<SourceDates>,
    ) -> anyhow::Result<String> {
        if name == "Broken" {
            anyhow::bail!("the page was refused");
        }
        self.documents
            .lock()
            .unwrap()
            .push((id, name.to_string(), folder));
        Ok(id.to_string())
    }

    async fn create_task(
        &self,
        _: &MacroUserIdStr<'static>,
        _: Uuid,
        _: &str,
        _: &str,
        _: &NotionLinks,
        _: &ImportedTaskProperties,
        _: Option<Uuid>,
        _: Option<SourceDates>,
    ) -> anyhow::Result<String> {
        anyhow::bail!("a one-click import copies databases as databases, never as tasks")
    }

    async fn create_database(
        &self,
        _: &MacroUserIdStr<'static>,
        name: &str,
    ) -> anyhow::Result<NewDatabase> {
        self.databases.lock().unwrap().push(name.to_string());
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
        Ok(ops
            .iter()
            .filter_map(|op| match op {
                DatabaseOp::Rows {
                    table,
                    change: RowsChange::Insert { rows, .. },
                } => {
                    self.inserted_rows.fetch_add(rows.len(), Ordering::SeqCst);
                    self.row_texts
                        .lock()
                        .unwrap()
                        .extend(rows.iter().map(|row| {
                            row.iter()
                                .filter_map(|cell| match &cell.value {
                                    CellValue::Text(text) => Some(text.clone()),
                                    _ => None,
                                })
                                .collect::<Vec<_>>()
                        }));
                    Some(OpResult::Rows {
                        table: *table,
                        table_version: TableVersion(1),
                        change: RowsResult::Inserted {
                            rows: rows
                                .iter()
                                .map(|_| RowId::from_uuid(Uuid::now_v7()))
                                .collect(),
                        },
                    })
                }
                _ => None,
            })
            .collect())
    }

    async fn team_members(&self, _: &MacroUserIdStr<'static>) -> anyhow::Result<Vec<TeamMember>> {
        Ok(self.members.clone())
    }

    /// Every table seen as one: the second text of each inserted row is
    /// its source id (a contact without email's row is its name, then
    /// its source id).
    async fn existing_table(
        &self,
        _: &MacroUserIdStr<'static>,
        _: Uuid,
        _: ColumnId,
    ) -> anyhow::Result<crate::domain::ports::ExistingTable> {
        Ok(crate::domain::ports::ExistingTable {
            table: TableId::from_uuid(Uuid::now_v7()),
            columns: vec![ColumnId::from_uuid(Uuid::now_v7())],
            values: self
                .row_texts
                .lock()
                .unwrap()
                .iter()
                .filter_map(|row| row.get(1).cloned())
                .collect(),
        })
    }
}

impl EntityCreator for Writer {
    async fn can_view(
        &self,
        _: &MacroUserIdStr<'static>,
        _: crate::domain::models::ImportSource,
        _: &str,
    ) -> anyhow::Result<bool> {
        Ok(true)
    }

    async fn create_task(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &str,
        _: &str,
        _: &ImportedTaskProperties,
    ) -> anyhow::Result<String> {
        unimplemented!("workspace imports write through WorkspaceWriter")
    }

    async fn create_notion_document(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &str,
        _: &str,
        _: &NotionLinks,
        _: &ImportedDocumentProperties,
    ) -> anyhow::Result<String> {
        unimplemented!("workspace imports write through WorkspaceWriter")
    }

    async fn create_channel(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &str,
        _: &ImportTargetReservation,
        _: &[String],
    ) -> anyhow::Result<Uuid> {
        unimplemented!("workspace imports write no channels")
    }
}

type Service = ImportServiceImpl<
    PgImportRepo,
    NoConnector,
    Writer,
    crate::domain::service::NoSlackSource,
    Notion,
>;

/// Everything one test drives: the service, its fakes, and the model that
/// must never be asked.
struct Harness {
    service: Service,
    writer: Arc<Writer>,
    notion: Arc<Workspace>,
    linear: Arc<Tracker>,
    jira: Arc<Tracker>,
    model: Arc<NoModel>,
}

fn harness(pool: &PgPool, members: Vec<TeamMember>) -> Harness {
    let notion = Arc::new(Workspace::new());
    let linear = Arc::new(Tracker(Mutex::new(tracker_workspace())));
    let jira = Arc::new(Tracker(Mutex::new(tracker_workspace())));
    let model = Arc::new(NoModel::default());
    let writer = Arc::new(Writer {
        members,
        ..Writer::default()
    });
    let mut service = ImportServiceImpl::new(
        PgImportRepo::new(pool.clone()),
        Arc::new(NoConnector),
        writer.clone(),
        Arc::new(ai_usage::NoOpUsageRecorder),
    )
    .with_notion_connections(Arc::new(Notion(Arc::clone(&notion))))
    .with_tracker_connections(linear.clone(), jira.clone());
    service.decision = model.clone();
    Harness {
        service,
        writer,
        notion,
        linear,
        jira,
        model,
    }
}

impl Harness {
    /// Import everything from `source` and wait until planning and writing
    /// are over.
    async fn import_everything(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
    ) -> NotionImportReport {
        let tracker = TaskTracker::new();
        let service = self
            .service
            .clone()
            .with_job_shutdown(CancellationToken::new(), tracker.clone());
        service.import_everything(user, source, None).await.unwrap();
        tracker.close();
        tracker.wait().await;
        service.workspace_import_report(user, source).await.unwrap()
    }

    fn writer(&self) -> &Writer {
        self.service.creator.as_ref()
    }
}

/// A Macro user on `team`, which is made on first use.
async fn member(pool: &PgPool, label: &str, team: Uuid) -> MacroUserIdStr<'static> {
    let id = Uuid::now_v7();
    let email = format!("{label}@example.com");
    let user_id = format!("macro|{email}");
    sqlx::query!(
        "INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES ($1, $2, $3, $2)",
        id,
        label,
        email,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO \"User\" (id, email, macro_user_id) VALUES ($1, $2, $3)",
        user_id,
        email,
        id,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO team (id, name, owner_id) VALUES ($1, 'One click', $2) ON CONFLICT (id) DO NOTHING",
        team,
        user_id,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO team_user (user_id, team_id, team_role) VALUES ($1, $2, 'member')",
        user_id,
        team,
    )
    .execute(pool)
    .await
    .unwrap();
    MacroUserIdStr::parse_from_str(&user_id)
        .unwrap()
        .into_owned()
}

fn ada(user: &MacroUserIdStr<'static>) -> TeamMember {
    TeamMember {
        user_id: user.clone(),
        email: "one-click-ada@example.com".into(),
    }
}

async fn ledger(
    service: &Service,
    user: &MacroUserIdStr<'static>,
    source: ImportSource,
) -> Vec<ImportEntity> {
    service.repo.list(user, Some(source), None).await.unwrap()
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn notion_comes_over_one_to_one_without_a_model_and_a_rerun_adds_only_what_is_new(
    pool: PgPool,
) {
    let team = Uuid::now_v7();
    let owner = member(&pool, "one-click-owner", team).await;
    let teammate = member(&pool, "one-click-ada", team).await;
    let harness = harness(&pool, vec![ada(&teammate)]);

    let report = harness
        .import_everything(&owner, ImportSource::Notion)
        .await;

    assert_eq!(harness.model.calls.load(Ordering::SeqCst), 0, "no model");
    assert!(report.one_click);
    assert_eq!(report.status, Some(RunStatus::Completed));
    assert_eq!((report.pages, report.data_sources), (3, 1));
    assert_eq!(report.database_rows, 2);
    assert_eq!(report.imported, 3, "Handbook, Onboarding and Projects");
    assert_eq!(report.failures.len(), 1, "one bad page is recorded");
    assert_eq!(report.failures[0].title, "Broken");
    assert_eq!(report.skip + report.hand, 0, "nothing is left behind");

    // The page tree: the handbook becomes a folder holding its own
    // document and the pages under it.
    let writer = harness.writer();
    let folders = writer.folders.lock().unwrap().clone();
    let handbook = folders
        .iter()
        .find(|(_, name, _)| name == "Handbook")
        .map(|(id, _, _)| *id)
        .expect("the handbook became a folder");
    let documents = writer.documents.lock().unwrap().clone();
    let onboarding = documents
        .iter()
        .find(|(_, name, _)| name == "Onboarding")
        .expect("the child page became a document");
    assert_eq!(onboarding.2, Some(handbook), "it stays under its parent");
    assert_eq!(
        writer.databases.lock().unwrap().as_slice(),
        ["Projects"],
        "the data source became one database"
    );
    assert_eq!(writer.inserted_rows.load(Ordering::SeqCst), 2);

    // Everything was staged by the one-click path, with no review.
    let rows = ledger(&harness.service, &owner, ImportSource::Notion).await;
    assert!(
        rows.iter()
            .all(|row| row.initiator == Initiator::OneClick && row.review_id.is_none())
    );
    // Shared with the importer's team: the shared copies carry its id.
    assert!(
        rows.iter()
            .filter(|row| row.status == ImportStatus::Imported)
            .all(|row| row.team_id == Some(team))
    );

    // A page added in Notion since: the rerun writes it, retries the broken
    // page, and rewrites nothing already imported.
    harness.notion.pages.lock().unwrap().push(notion_page(
        'f',
        "New since",
        NotionParent::Workspace,
    ));
    let before = writer.documents.lock().unwrap().len();
    let report = harness
        .import_everything(&owner, ImportSource::Notion)
        .await;
    assert_eq!(report.status, Some(RunStatus::Completed));
    let documents = writer.documents.lock().unwrap().clone();
    assert_eq!(
        documents[before..]
            .iter()
            .map(|(_, name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["New since"],
        "only the new page is written"
    );
    assert_eq!(
        writer.databases.lock().unwrap().len(),
        1,
        "no second database"
    );
    assert_eq!(
        writer.inserted_rows.load(Ordering::SeqCst),
        2,
        "no row twice"
    );
    assert_eq!(harness.model.calls.load(Ordering::SeqCst), 0);

    let runs = harness.service.one_click_runs(&owner).await.unwrap();
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().all(|run| run.status == RunStatus::Completed
        && run.source == ImportSource::Notion
        && run.finished_at.is_some()));
    assert_eq!(
        runs[0].report.as_ref().map(|report| report.failures.len()),
        Some(1)
    );
}

async fn tracker_comes_over_one_to_one(pool: PgPool, source: ImportSource) {
    let team = Uuid::now_v7();
    let owner = member(&pool, &format!("{}-owner", source.as_ref()), team).await;
    let teammate = member(&pool, "one-click-ada", team).await;
    let harness = harness(&pool, vec![ada(&teammate)]);

    let report = harness.import_everything(&owner, source).await;

    assert_eq!(harness.model.calls.load(Ordering::SeqCst), 0, "no model");
    assert_eq!(report.status, Some(RunStatus::Completed));
    assert_eq!((report.issues, report.projects), (3, 2));
    assert_eq!(report.failures.len(), 1, "one bad issue is recorded");
    assert_eq!(report.failures[0].title, "Broken");
    assert_eq!(report.imported, 4, "two projects and two tasks");

    let writer = harness.writer();
    let projects = writer.projects.lock().unwrap().clone();
    assert_eq!(
        projects
            .iter()
            .map(|(_, name, shared)| (name.as_str(), *shared))
            .collect::<Vec<_>>(),
        [("Engineering", true), ("Launch", true)]
    );
    let tasks = writer.tasks.lock().unwrap().clone();
    let (lead, _, lead_body, lead_properties) = tasks
        .iter()
        .find(|(_, name, _, _)| name == "Plan the launch")
        .cloned()
        .unwrap();
    assert_eq!(
        lead_properties,
        ImportedTaskProperties {
            status: Some("In Progress".into()),
            priority: Some("High".into()),
            due_date: Some("2025-09-30".into()),
            assignee_email: Some("one-click-ada@example.com".into()),
        }
    );
    // What has no property stays in the body as text.
    for kept in [
        "Status: In Review",
        "Type: Bug",
        "Estimate: 3",
        "Labels: launch, q3",
    ] {
        assert!(lead_body.contains(kept), "{kept} is kept in the body");
    }
    let (sub, _, sub_body, _) = tasks
        .iter()
        .find(|(_, name, _, _)| name == "Draft the post")
        .cloned()
        .unwrap();
    assert!(
        sub_body.contains("Assignee: contractor@elsewhere.test"),
        "an assignee outside the workspace is kept as text"
    );
    let links = writer.links.lock().unwrap().clone();
    let launch = projects
        .iter()
        .find(|(_, name, _)| name == "Launch")
        .map(|(id, _, _)| *id);
    let lead_links = links.iter().find(|(id, _)| *id == lead).unwrap();
    assert_eq!(lead_links.1.project, launch);
    assert_eq!(lead_links.1.labels, ["launch", "q3"]);
    let sub_links = links.iter().find(|(id, _)| *id == sub).unwrap();
    assert_eq!(
        sub_links.1.parent,
        Some(lead),
        "sub-issues keep their parent"
    );

    // A new issue since: only it is written.
    let tracker = match source {
        ImportSource::Jira => &harness.jira,
        _ => &harness.linear,
    };
    tracker
        .0
        .lock()
        .unwrap()
        .issues
        .push(issue("t-4", "Added later"));
    let report = harness.import_everything(&owner, source).await;
    assert_eq!(report.status, Some(RunStatus::Completed));
    let tasks = writer.tasks.lock().unwrap().clone();
    assert_eq!(
        tasks
            .iter()
            .map(|(_, name, _, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["Plan the launch", "Draft the post", "Added later"],
        "nothing is written twice"
    );
    assert_eq!(writer.projects.lock().unwrap().len(), 2);
    assert_eq!(harness.model.calls.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn linear_comes_over_one_to_one_and_a_rerun_adds_only_what_is_new(pool: PgPool) {
    tracker_comes_over_one_to_one(pool, ImportSource::Linear).await;
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn jira_comes_over_one_to_one_and_a_rerun_adds_only_what_is_new(pool: PgPool) {
    tracker_comes_over_one_to_one(pool, ImportSource::Jira).await;
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn imports_stay_with_the_importer_and_their_team(pool: PgPool) {
    let owner = member(&pool, "one-click-scoped", Uuid::now_v7()).await;
    let outsider = member(&pool, "one-click-outsider", Uuid::now_v7()).await;
    let harness = harness(&pool, Vec::new());

    harness
        .import_everything(&owner, ImportSource::Linear)
        .await;

    assert!(
        ledger(&harness.service, &outsider, ImportSource::Linear)
            .await
            .is_empty(),
        "another team sees none of the ledger"
    );
    assert!(
        harness
            .service
            .one_click_runs(&outsider)
            .await
            .unwrap()
            .is_empty(),
        "nor the run"
    );
    let report = harness
        .service
        .workspace_import_report(&outsider, ImportSource::Linear)
        .await
        .unwrap();
    assert_eq!((report.status, report.imported), (None, 0));
    assert_eq!(
        harness.service.one_click_runs(&owner).await.unwrap().len(),
        1
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_reviewed_plan_still_asks_the_model(pool: PgPool) {
    // Proves the fake would notice: the agent-led path consults it.
    let owner = member(&pool, "one-click-reviewed", Uuid::now_v7()).await;
    let harness = harness(&pool, Vec::new());
    let tracker = TaskTracker::new();
    let service = harness
        .service
        .clone()
        .with_job_shutdown(CancellationToken::new(), tracker.clone());
    service
        .prepare_workspace_import(
            &owner,
            ImportSource::Linear,
            Some(NotionSharing::Personal),
            std::time::Duration::ZERO,
        )
        .await
        .unwrap();
    tracker.close();
    tracker.wait().await;
    assert!(harness.model.calls.load(Ordering::SeqCst) > 0);
    let report = service
        .workspace_import_report(&owner, ImportSource::Linear)
        .await
        .unwrap();
    assert_eq!(report.status, Some(RunStatus::Ready), "it waits for review");
    assert!(!report.one_click);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn sharing_left_to_the_model_is_refused(pool: PgPool) {
    let owner = member(&pool, "one-click-ai", Uuid::now_v7()).await;
    let harness = harness(&pool, Vec::new());
    let refused = harness
        .service
        .import_everything(&owner, ImportSource::Notion, Some(NotionSharing::Ai))
        .await;
    assert!(matches!(refused, Err(ImportError::NotReady(_))));
    assert!(
        harness
            .service
            .repo
            .list_runs(&owner)
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn slack_is_not_a_one_click_source(pool: PgPool) {
    let owner = member(&pool, "one-click-slack", Uuid::now_v7()).await;
    let harness = harness(&pool, Vec::new());
    assert!(
        harness
            .service
            .import_everything(&owner, ImportSource::Slack, None)
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_rerun_with_nothing_new_completes_without_writing(pool: PgPool) {
    let owner = member(&pool, "one-click-unchanged", Uuid::now_v7()).await;
    let harness = harness(&pool, Vec::new());
    harness.import_everything(&owner, ImportSource::Jira).await;
    // The broken issue still fails; drop it so the workspace is fully in.
    harness
        .jira
        .0
        .lock()
        .unwrap()
        .issues
        .retain(|issue| issue.title != "Broken");
    let before = harness.writer().tasks.lock().unwrap().len();

    let report = harness.import_everything(&owner, ImportSource::Jira).await;

    assert_eq!(report.status, Some(RunStatus::Completed));
    assert_eq!(harness.writer().tasks.lock().unwrap().len(), before);
    let runs = harness.service.one_click_runs(&owner).await.unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].status, RunStatus::Completed);
    assert!(runs[0].finished_at.is_some());
}
