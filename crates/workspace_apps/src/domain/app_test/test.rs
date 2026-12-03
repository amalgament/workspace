//! Test runs with a fake browser: it makes the bridge calls an app would
//! and reports the steps, so the bridge rules and the report are checked
//! without one.

use chrono::Utc;
use entity_access::domain::models::{
    AccessLevel, EditAccessLevel, Entity, EntityPermission, EntityType, OwnerAccessLevel,
};
use serde_json::json;
use workspace_query::QueryResult;

use super::*;
use crate::domain::models::{
    AppAction, AppActionRun, AppActions, AppBridgeCapability, AppDetail, AppRowWritten, AppSharing,
    AppSource, AppSummary, AppVersionSummary, ApproveDataShare, CreateApp, DeclaredDatabase,
    SharedDatabase, UpdateApp,
};

const USER: &str = "tester@example.com";

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email(USER).unwrap()
}

fn receipt(app: Uuid) -> EntityAccessReceipt<ViewAccessLevel> {
    EntityAccessReceipt::try_new_authenticated_user(
        user(),
        Entity {
            entity_id: app.to_string().into(),
            entity_type: EntityType::App,
        },
        EntityPermission::AccessLevel {
            access_level: AccessLevel::Edit,
        },
    )
    .unwrap()
}

#[derive(Clone, Copy)]
struct Fixture {
    app: Uuid,
    database: Uuid,
    table: Uuid,
}

fn fixture() -> Fixture {
    Fixture {
        app: Uuid::now_v7(),
        database: Uuid::now_v7(),
        table: Uuid::now_v7(),
    }
}

/// An apps service that answers the calls a test makes and records writes.
struct FakeService {
    fixture: Fixture,
    consented: bool,
    manifest: AppManifest,
    written: Mutex<Vec<String>>,
}

impl FakeService {
    fn new(fixture: Fixture) -> Self {
        let manifest = AppManifest {
            writes: vec![DeclaredDatabase {
                database_id: fixture.database,
                table_ids: vec![fixture.table],
                name: String::new(),
            }],
            actions: vec![
                action("addLoan", AppActionKind::AddRow, &fixture),
                action("markPaid", AppActionKind::UpdateRow, &fixture),
                action("followUp", AppActionKind::CreateTask, &fixture),
            ],
            ..AppManifest::default()
        };
        Self {
            fixture,
            consented: true,
            manifest,
            written: Mutex::new(Vec::new()),
        }
    }

    fn written(&self) -> Vec<String> {
        self.written.lock().unwrap().clone()
    }
}

fn action(name: &str, kind: AppActionKind, fixture: &Fixture) -> AppAction {
    serde_json::from_value(json!({
        "name": name,
        "label": name,
        "description": "test action",
        "kind": match kind {
            AppActionKind::AddRow => "addRow",
            AppActionKind::UpdateRow => "updateRow",
            AppActionKind::CreateTask => "createTask",
        },
        "databaseId": fixture.database,
        "tableId": fixture.table,
        "inputs": [],
    }))
    .unwrap()
}

impl AppService for FakeService {
    async fn create(
        &self,
        _: MacroUserIdStr<'static>,
        _: CreateApp,
    ) -> Result<AppDetail, AppError> {
        unreachable!("a test never creates an app")
    }
    async fn get(&self, _: EntityAccessReceipt<ViewAccessLevel>) -> Result<AppDetail, AppError> {
        Ok(AppDetail {
            id: self.fixture.app,
            name: "Loans".to_owned(),
            owner_id: USER.to_owned(),
            team_id: None,
            sharing: AppSharing::Private,
            access: AccessLevel::Edit,
            version: 4,
            source: AppSource {
                html: "<h1>Loans</h1>".to_owned(),
                css: String::new(),
                js: "render()".to_owned(),
            },
            queries: Vec::new(),
            manifest: self.manifest.clone(),
            author_id: USER.to_owned(),
            consented: self.consented,
            note: "Edited".to_owned(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
            shared_data: Vec::new(),
            shared_channels: 0,
        })
    }
    async fn update(
        &self,
        _: EntityAccessReceipt<EditAccessLevel>,
        _: UpdateApp,
    ) -> Result<AppDetail, AppError> {
        unreachable!("a test never edits the app")
    }
    async fn versions(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<Vec<AppVersionSummary>, AppError> {
        unreachable!("a test never lists versions")
    }
    async fn restore(
        &self,
        _: EntityAccessReceipt<EditAccessLevel>,
        _: i32,
        _: Option<i32>,
    ) -> Result<AppDetail, AppError> {
        unreachable!("the tester never restores; the tool does")
    }
    async fn share_with_channels(
        &self,
        _: EntityAccessReceipt<OwnerAccessLevel>,
        _: Vec<crate::domain::models::ChannelShare>,
    ) -> Result<crate::domain::models::ChannelSharing, AppError> {
        unreachable!("a test never shares the app")
    }
    async fn set_trashed(
        &self,
        _: EntityAccessReceipt<OwnerAccessLevel>,
        _: bool,
    ) -> Result<(), AppError> {
        unreachable!("a test never trashes the app")
    }
    async fn delete(&self, _: EntityAccessReceipt<OwnerAccessLevel>) -> Result<(), AppError> {
        unreachable!("a test never deletes the app")
    }
    async fn list(&self, _: MacroUserIdStr<'static>) -> Result<Vec<AppSummary>, AppError> {
        unreachable!("a test never lists apps")
    }
    async fn outlines(
        &self,
        _: MacroUserIdStr<'static>,
        _: usize,
    ) -> Result<Vec<crate::domain::models::AppOutline>, AppError> {
        unreachable!("a test never lists apps")
    }
    async fn approve_data_share(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: ApproveDataShare,
    ) -> Result<SharedDatabase, AppError> {
        unreachable!("a test never shares data")
    }
    async fn consent(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: i32,
    ) -> Result<AppDetail, AppError> {
        unreachable!("a test never consents")
    }
    async fn authorize_bridge(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: AppBridgeCapability,
    ) -> Result<(), AppError> {
        Ok(())
    }
    async fn authorize_file(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: Uuid,
    ) -> Result<(), AppError> {
        Ok(())
    }
    async fn read_rows(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        request: ReadAppRows,
    ) -> Result<AppRows, AppError> {
        if request.sql.contains("broken") {
            return Err(AppError::Invalid("no column named broken".to_owned()));
        }
        // A read back names the rows it wants; answer each with one cell.
        let ids: Vec<String> = request
            .sql
            .split('\'')
            .skip(1)
            .step_by(2)
            .map(str::to_owned)
            .collect();
        Ok(AppRows {
            column_info: Vec::new(),
            columns: vec!["Borrower".to_owned()],
            rows: ids
                .iter()
                .map(|_| {
                    let mut row = Map::new();
                    row.insert("Borrower".to_owned(), json!("Test Ada"));
                    row
                })
                .collect(),
            row_ids: ids,
            raw_rows: Vec::new(),
        })
    }
    async fn add_row(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        request: AddAppRow,
    ) -> Result<AppRowWritten, AppError> {
        self.written
            .lock()
            .unwrap()
            .push(format!("add {}", request.table_id));
        Ok(AppRowWritten {
            row_id: Some(Uuid::now_v7()),
        })
    }
    async fn update_row(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        request: UpdateAppRow,
    ) -> Result<AppRowWritten, AppError> {
        self.written
            .lock()
            .unwrap()
            .push(format!("update {}", request.row_id));
        Ok(AppRowWritten { row_id: None })
    }
    async fn sample_tables(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &AppManifest,
    ) -> Result<Vec<TableSample>, AppError> {
        Ok(vec![TableSample {
            database_id: self.fixture.database,
            table_id: self.fixture.table,
            sql_name: "Loans".to_owned(),
            columns: Vec::new(),
            sample_row: None,
            error: None,
        }])
    }
    async fn actions(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<AppActions, AppError> {
        unreachable!("a test reads actions from the manifest")
    }
    async fn me(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<crate::domain::models::AppViewer, AppError> {
        unreachable!("no fake page asks who it runs for")
    }
    async fn run_action(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        name: &str,
        request: RunAppAction,
        _: Option<bot_id::BotId>,
    ) -> Result<AppActionRun, AppError> {
        self.written.lock().unwrap().push(format!("action {name}"));
        let added = matches!(name, "addLoan" | "addRow");
        Ok(AppActionRun {
            action: name.to_owned(),
            row_id: added.then(Uuid::now_v7),
            changed_row_id: request
                .input
                .get("rowId")
                .and_then(Value::as_str)
                .and_then(|id| id.parse().ok()),
            result: None,
            task_id: None,
        })
    }
    async fn run_query(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: &str,
    ) -> Result<QueryResult, AppError> {
        Err(AppError::RateLimited)
    }
}

/// One bridge call the fake page makes.
#[derive(Clone)]
enum Call {
    Plain(&'static str, Value),
    /// runAction or updateRow on the row the call at this index added.
    OnAddedRow(&'static str, usize),
    /// updateRow on that row's id, but naming another table.
    OnAddedRowElsewhere(usize),
}

/// A browser stand-in: loads, makes its calls in order, and reports each
/// step ok or, past `fail_at`, fails it.
struct FakeRunner {
    calls: Vec<Call>,
    console: Vec<ConsoleEntry>,
    fail_at: Option<usize>,
    /// Fail the whole run after the calls, as a crashed browser does.
    crash: bool,
}

impl AppTestRunner for FakeRunner {
    async fn run<'a>(
        &'a self,
        page: &'a TestPage,
        steps: &'a [TestStep],
        bridge: &'a dyn TestBridge,
    ) -> Result<RunTrace, rootcause::Report> {
        assert_eq!(page.version, 4);
        let mut answers: Vec<Value> = Vec::new();
        for call in &self.calls {
            let answer = match call {
                Call::Plain(method, args) => bridge.call(method, args.clone()).await,
                Call::OnAddedRow(method, index) => {
                    let row = answers[*index]["rowId"].clone();
                    let args = match *method {
                        "updateRow" => json!({
                            "databaseId": page.manifest.writes[0].database_id,
                            "tableId": page.manifest.writes[0].table_ids[0],
                            "rowId": row,
                            "cells": {},
                        }),
                        _ => json!({"name": "markPaid", "input": {"rowId": row}}),
                    };
                    bridge.call(method, args).await
                }
                Call::OnAddedRowElsewhere(index) => {
                    let args = json!({
                        "databaseId": page.manifest.writes[0].database_id,
                        "tableId": Uuid::now_v7(),
                        "rowId": answers[*index]["rowId"].clone(),
                        "cells": {},
                    });
                    bridge.call("updateRow", args).await
                }
            };
            answers.push(answer.unwrap_or(Value::Null));
        }
        if self.crash {
            return Err(rootcause::report!("the test browser went away"));
        }
        let mut outcomes = Vec::new();
        for (index, _) in steps.iter().enumerate() {
            if self.fail_at == Some(index) {
                outcomes.push(StepOutcome {
                    ok: false,
                    error: Some("no button with the text Save".to_owned()),
                    visible_text: "Loans".to_owned(),
                });
                break;
            }
            outcomes.push(StepOutcome {
                ok: true,
                error: None,
                visible_text: "Loans\nTest Ada".to_owned(),
            });
        }
        Ok(RunTrace {
            loaded: true,
            loaded_text: "Loans".to_owned(),
            steps: outcomes,
            console: self.console.clone(),
            blocked_requests: Vec::new(),
        })
    }
}

/// Data that records deletes.
#[derive(Default)]
struct FakeData {
    deleted: Mutex<Vec<Uuid>>,
}

impl AppData for FakeData {
    async fn openable_databases(
        &self,
        _: &MacroUserIdStr<'static>,
    ) -> Result<Vec<OpenableDatabase>, rootcause::Report> {
        Ok(Vec::new())
    }
    async fn read_rows(
        &self,
        _: &MacroUserIdStr<'static>,
        _: Uuid,
        _: &[Uuid],
        _: &str,
    ) -> Result<AppRows, AppDataError> {
        unreachable!("the tester reads through the service")
    }
    async fn write_row(
        &self,
        _: &MacroUserIdStr<'static>,
        _: Option<BotId>,
        _: Uuid,
        _: RowWrite,
    ) -> Result<Option<Uuid>, AppDataError> {
        unreachable!("the tester writes through the service")
    }
    async fn delete_rows(
        &self,
        _: &MacroUserIdStr<'static>,
        _: Uuid,
        _: Uuid,
        rows: &[Uuid],
    ) -> Result<usize, AppDataError> {
        self.deleted.lock().unwrap().extend_from_slice(rows);
        Ok(rows.len())
    }
}

fn click(target: &str) -> TestStep {
    TestStep::Click {
        target: target.to_owned(),
    }
}

fn add_row_args(fixture: &Fixture) -> Value {
    json!({
        "databaseId": fixture.database,
        "tableId": fixture.table,
        "cells": {},
    })
}

fn tester(
    fixture: Fixture,
    runner: FakeRunner,
) -> (
    AppTester<FakeService, FakeData, FakeRunner>,
    Arc<FakeService>,
    Arc<FakeData>,
    Uuid,
) {
    let app = fixture.app;
    let service = Arc::new(FakeService::new(fixture));
    let data = Arc::new(FakeData::default());
    (
        AppTester::new(service.clone(), data.clone(), runner),
        service,
        data,
        app,
    )
}

#[tokio::test]
async fn a_clean_run_passes_and_its_rows_are_read_back_and_removable() {
    let fixture = fixture();
    let add = add_row_args(&fixture);
    let (tester, service, data, app) = tester(
        fixture,
        FakeRunner {
            calls: vec![
                Call::Plain("addRow", add),
                Call::Plain("runAction", json!({"name": "addLoan", "input": {}})),
                Call::Plain("toast", json!({"message": "Saved"})),
            ],
            console: vec![ConsoleEntry {
                level: ConsoleLevel::Log,
                text: "ready".to_owned(),
            }],
            fail_at: None,
            crash: false,
        },
    );
    let report = tester
        .run_test(receipt(app), &[click("Add loan"), click("Save")])
        .await
        .unwrap();
    assert!(report.passed, "{report:?}");
    assert_eq!(report.version, 4);
    assert_eq!(report.toasts, vec!["Saved".to_owned()]);
    assert_eq!(report.test_rows.len(), 2);
    assert!(
        report.test_rows.iter().all(|row| row
            .cells
            .as_ref()
            .is_some_and(|cells| cells["Borrower"] == "Test Ada")),
        "{:?}",
        report.test_rows
    );
    assert!(report.summary.starts_with("Passed: 2 of 2 steps worked"));
    assert_eq!(service.written().len(), 2);

    let removed = tester
        .remove_test_rows(receipt(app), report.run_id)
        .await
        .unwrap();
    assert_eq!(removed.removed, 2);
    let rows: Vec<Uuid> = report.test_rows.iter().map(|row| row.row_id).collect();
    assert_eq!(*data.deleted.lock().unwrap(), rows);
    // A run's rows are removed once.
    assert!(
        tester
            .remove_test_rows(receipt(app), report.run_id)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_test_changes_only_rows_it_added() {
    let fixture = fixture();
    let add = add_row_args(&fixture);
    let someone_elses = json!({
        "databaseId": fixture.database,
        "tableId": fixture.table,
        "rowId": Uuid::now_v7(),
        "cells": {},
    });
    let (tester, service, _, app) = tester(
        fixture,
        FakeRunner {
            calls: vec![
                Call::Plain("updateRow", someone_elses),
                Call::Plain(
                    "runAction",
                    json!({"name": "markPaid", "input": {"rowId": Uuid::now_v7()}}),
                ),
                Call::Plain("addRow", add),
                Call::OnAddedRow("updateRow", 2),
                Call::OnAddedRow("runAction", 2),
            ],
            console: Vec::new(),
            fail_at: None,
            crash: false,
        },
    );
    let report = tester
        .run_test(receipt(app), &[click("Paid")])
        .await
        .unwrap();
    // The two refusals are skips, not failures.
    assert!(report.passed, "{report:?}");
    assert_eq!(report.skipped.len(), 2, "{:?}", report.skipped);
    let written = service.written();
    assert_eq!(written.len(), 3, "{written:?}");
    assert!(written[0].starts_with("add"));
    assert!(written[1].starts_with("update"));
    assert_eq!(written[2], "action markPaid");
}

#[tokio::test]
async fn outward_and_unserved_calls_are_skipped_not_run() {
    let fixture = fixture();
    let (tester, service, _, app) = tester(
        fixture,
        FakeRunner {
            calls: vec![
                Call::Plain("runAction", json!({"name": "followUp", "input": {}})),
                Call::Plain("createTask", json!({"title": "x"})),
                Call::Plain("createDocument", json!({"title": "x", "markdown": "y"})),
                Call::Plain("download", json!({"name": "loans.csv", "data": "a,b"})),
                Call::Plain("print", json!({"title": "x", "html": "<p>x</p>"})),
                Call::Plain("copyText", json!({"text": "x"})),
                Call::Plain("listContacts", json!({"limit": 5})),
            ],
            console: Vec::new(),
            fail_at: None,
            crash: false,
        },
    );
    let report = tester.run_test(receipt(app), &[]).await.unwrap();
    assert!(report.passed, "{report:?}");
    assert_eq!(report.skipped.len(), 7, "{:?}", report.skipped);
    assert!(service.written().is_empty());
    assert!(report.test_rows.is_empty());
}

#[tokio::test]
async fn failures_show_in_the_report() {
    let fixture = fixture();
    let (tester, _, _, app) = tester(
        fixture,
        FakeRunner {
            calls: vec![
                Call::Plain(
                    "readRows",
                    json!({"databaseId": fixture.database, "sql": "SELECT broken FROM Loans"}),
                ),
                Call::Plain("runQuery", json!({"name": "open"})),
            ],
            console: vec![ConsoleEntry {
                level: ConsoleLevel::Error,
                text: "TypeError: rows is undefined".to_owned(),
            }],
            fail_at: Some(1),
            crash: false,
        },
    );
    let report = tester
        .run_test(receipt(app), &[click("Add"), click("Save"), click("Close")])
        .await
        .unwrap();
    assert!(!report.passed);
    assert_eq!(report.failed_calls.len(), 2, "{:?}", report.failed_calls);
    assert_eq!(report.failed_calls[0].method, "readRows");
    assert!(report.failed_calls[0].error.contains("broken"));
    assert_eq!(report.console_errors, vec!["TypeError: rows is undefined"]);
    assert!(report.steps[0].ok);
    assert_eq!(
        report.steps[1].error.as_deref(),
        Some("no button with the text Save")
    );
    assert_eq!(
        report.steps[2].error.as_deref(),
        Some("not run, after an earlier step failed")
    );
    assert!(
        report.summary.starts_with("Failed: 1 of 3 steps worked"),
        "{}",
        report.summary
    );
}

#[tokio::test]
async fn an_app_the_person_has_not_allowed_is_not_run() {
    let fixture = fixture();
    let app = fixture.app;
    let mut service = FakeService::new(fixture);
    service.consented = false;
    let tester = AppTester::new(
        Arc::new(service),
        Arc::new(FakeData::default()),
        FakeRunner {
            calls: Vec::new(),
            console: Vec::new(),
            fail_at: None,
            crash: false,
        },
    );
    assert!(matches!(
        tester.run_test(receipt(app), &[]).await,
        Err(AppError::Undeclared(_))
    ));
}

#[tokio::test]
async fn only_the_runs_viewer_on_its_app_removes_its_rows() {
    let fixture = fixture();
    let add = add_row_args(&fixture);
    let (tester, _, data, app) = tester(
        fixture,
        FakeRunner {
            calls: vec![Call::Plain("addRow", add)],
            console: Vec::new(),
            fail_at: None,
            crash: false,
        },
    );
    let report = tester.run_test(receipt(app), &[]).await.unwrap();
    assert!(
        tester
            .remove_test_rows(receipt(Uuid::now_v7()), report.run_id)
            .await
            .is_err()
    );
    assert!(
        tester
            .remove_test_rows(receipt(app), Uuid::now_v7())
            .await
            .is_err()
    );
    assert!(data.deleted.lock().unwrap().is_empty());
}

#[test]
fn steps_read_as_plain_json_and_too_long_scripts_are_refused() {
    let steps: Vec<TestStep> = serde_json::from_value(json!([
        {"action": "fill", "target": "Borrower", "value": "Test Ada"},
        {"action": "select", "target": "Stage", "value": "Won"},
        {"action": "check", "target": "Paid"},
        {"action": "click", "target": "Add loan"},
        {"action": "waitForText", "text": "Test Ada", "timeoutMs": 5000},
        {"action": "expectText", "text": "1 loan"},
        {"action": "expectNoText", "text": "Error"},
    ]))
    .unwrap();
    assert!(check_steps(&steps).is_ok());
    assert_eq!(
        steps[2],
        TestStep::Check {
            target: "Paid".to_owned(),
            checked: true
        }
    );
    assert_eq!(steps[4].wait(), Duration::from_millis(5_000));
    assert_eq!(
        steps[3].wait(),
        Duration::from_millis(u64::from(DEFAULT_STEP_WAIT_MS))
    );
    assert!(check_steps(&vec![click("x"); MAX_TEST_STEPS + 1]).is_err());
    assert!(check_steps(&[click("  ")]).is_err());
    assert!(
        check_steps(&[TestStep::WaitForText {
            text: "x".to_owned(),
            timeout_ms: Some(MAX_STEP_WAIT_MS + 1),
        }])
        .is_err()
    );
}

#[test]
fn read_back_names_exactly_the_test_rows() {
    let row = Uuid::now_v7();
    assert_eq!(
        read_back_sql("Loans", &[row]),
        format!("SELECT * FROM Loans WHERE row_id IN ('{row}')")
    );
}

#[tokio::test]
async fn a_browser_that_fails_still_reports_and_keeps_its_rows() {
    let fixture = fixture();
    let add = add_row_args(&fixture);
    let (tester, _, data, app) = tester(
        fixture,
        FakeRunner {
            calls: vec![Call::Plain("addRow", add)],
            console: Vec::new(),
            fail_at: None,
            crash: true,
        },
    );
    let report = tester
        .run_test(receipt(app), &[click("Add")])
        .await
        .unwrap();
    assert!(!report.passed);
    assert!(
        report.summary.contains("the test browser stopped"),
        "{}",
        report.summary
    );
    assert_eq!(report.test_rows.len(), 1);
    let removed = tester
        .remove_test_rows(receipt(app), report.run_id)
        .await
        .unwrap();
    assert_eq!(removed.removed, 1);
    assert_eq!(data.deleted.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_row_id_counts_as_its_own_only_in_its_own_table() {
    let fixture = fixture();
    let add = add_row_args(&fixture);
    let (tester, service, _, app) = tester(
        fixture,
        FakeRunner {
            calls: vec![
                Call::Plain("addRow", add),
                // The added row's id, but named in another table.
                Call::OnAddedRowElsewhere(0),
            ],
            console: Vec::new(),
            fail_at: None,
            crash: false,
        },
    );
    let report = tester.run_test(receipt(app), &[]).await.unwrap();
    assert_eq!(report.skipped.len(), 1, "{:?}", report.skipped);
    assert_eq!(service.written().len(), 1);
}

#[tokio::test]
async fn a_run_answers_a_bounded_number_of_calls_and_keeps_a_bounded_log() {
    let fixture = fixture();
    let mut calls = Vec::new();
    for _ in 0..(MAX_BRIDGE_CALLS + 20) {
        calls.push(Call::Plain("toast", json!({"message": "x".repeat(2_000)})));
    }
    let (first, _, _, app) = tester(
        fixture,
        FakeRunner {
            calls,
            console: Vec::new(),
            fail_at: None,
            crash: false,
        },
    );
    let report = first.run_test(receipt(app), &[]).await.unwrap();
    assert_eq!(report.toasts.len(), MAX_REPORT_ENTRIES);
    assert!(report.toasts[0].chars().count() < 600);
    assert_eq!(report.failed_calls.len(), 20);
    assert!(report.failed_calls[0].error.contains("at most"));
    let big = json!({"message": "x".repeat(MAX_BRIDGE_ARGS_BYTES + 1)});
    let (second, _, _, app) = tester(
        fixture,
        FakeRunner {
            calls: vec![Call::Plain("toast", big)],
            console: Vec::new(),
            fail_at: None,
            crash: false,
        },
    );
    let report = second.run_test(receipt(app), &[]).await.unwrap();
    assert!(report.toasts.is_empty());
    assert!(report.failed_calls[0].error.contains("too large"));
}
