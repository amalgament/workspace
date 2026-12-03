//! Test runs: the AI loads an app it built as the person asking, runs a
//! short scripted flow (fill these fields, click this button, wait for this
//! text) and reads back what happened.
//!
//! The browser is behind the [`AppTestRunner`] port: it renders the app's
//! frame exactly as the workspace does, blocks every request but the
//! manifest's image hosts, runs the steps and reports what it saw. It holds
//! no credentials: every bridge call the app makes comes back through
//! [`TestBridge`], which [`ViewerBridge`] serves here through the same
//! [`AppService`] methods the app's own host calls, as the viewer, held to
//! the manifest, their consent and the rate limit. A test changes only what
//! it made: it adds rows (each recorded against the run, so
//! [`AppTester::remove_rows`] can delete exactly those), changes only rows
//! it added, and never creates tasks or documents. Downloads, prints and
//! copies are recorded, never performed. The tester's service writes as the
//! AI acting for the person (see [`OnBehalfOf`]), so test rows never start
//! the person's row-triggered routines, which could send something outside.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bot_id::BotId;
use entity_access::domain::models::{EntityAccessReceipt, ViewAccessLevel};
use macro_user_id::user_id::MacroUserIdStr;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::models::{
    AddAppRow, AppActionKind, AppDataError, AppError, AppManifest, AppRows, DataShareLevel,
    DataShareSkip, OpenableDatabase, ReadAppRows, RowWrite, RunAppAction, TableSample,
    UpdateAppRow,
};
use super::ports::{AppData, AppService};

/// Most steps one test runs.
pub const MAX_TEST_STEPS: usize = 30;
/// Longest a step waits for text, in milliseconds.
pub const MAX_STEP_WAIT_MS: u32 = 10_000;
/// How long a step waits for text when it does not say.
pub const DEFAULT_STEP_WAIT_MS: u32 = 3_000;
/// Longest target or text a step names.
pub const MAX_STEP_TEXT_CHARS: usize = 500;
/// Longest value a step types.
pub const MAX_STEP_VALUE_CHARS: usize = 5_000;
/// Most visible text a report keeps per step.
pub const MAX_VISIBLE_TEXT_CHARS: usize = 1_500;
/// Most rows one test may add.
pub const MAX_TEST_ROWS: usize = 25;
/// How long a run's rows can still be removed with RemoveAppTestRows.
pub const TEST_RUN_KEPT: Duration = Duration::from_secs(24 * 60 * 60);
/// Most runs a tester remembers at once.
const MAX_KEPT_RUNS: usize = 1_000;
/// Most bridge calls one run answers; past it every call is refused.
pub const MAX_BRIDGE_CALLS: usize = 500;
/// Largest arguments one bridge call may carry, as JSON bytes (the web
/// bridge's own largest is a print's two million characters of html, which
/// a test only records, so a test needs far less).
pub const MAX_BRIDGE_ARGS_BYTES: usize = 256 * 1024;
/// Most entries each of a report's lists keeps (toasts, skips, failures,
/// console errors, blocked requests).
pub const MAX_REPORT_ENTRIES: usize = 50;
/// Longest text one report entry keeps.
const MAX_ENTRY_CHARS: usize = 500;

/// One thing the test does in the app, in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum TestStep {
    /// Type `value` into a field, replacing what it holds. `target` is the
    /// field's label, placeholder or name, or a CSS selector.
    Fill {
        /// The field.
        target: String,
        /// What to type.
        value: String,
    },
    /// Click a button, link or other control. `target` is its visible text
    /// or a CSS selector.
    Click {
        /// The control.
        target: String,
    },
    /// Choose an option of a select by its visible text.
    Select {
        /// The select's label or name, or a CSS selector.
        target: String,
        /// The option's visible text.
        value: String,
    },
    /// Tick or untick a checkbox.
    Check {
        /// The checkbox's label or name, or a CSS selector.
        target: String,
        /// Ticked (true) or not.
        #[serde(default = "ticked")]
        checked: bool,
    },
    /// Wait until `text` shows on the page; fails after the timeout.
    WaitForText {
        /// The text, matched without regard to case or spacing.
        text: String,
        /// How long to wait, at most 10000 ms; 3000 when left out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u32>,
    },
    /// Fail unless `text` shows on the page now.
    ExpectText {
        /// The text.
        text: String,
    },
    /// Fail if `text` shows on the page now, such as an error message.
    ExpectNoText {
        /// The text.
        text: String,
    },
}

fn ticked() -> bool {
    true
}

impl TestStep {
    fn texts(&self) -> (&str, Option<&str>) {
        match self {
            Self::Fill { target, value } | Self::Select { target, value } => (target, Some(value)),
            Self::Click { target } | Self::Check { target, .. } => (target, None),
            Self::WaitForText { text, .. }
            | Self::ExpectText { text }
            | Self::ExpectNoText { text } => (text, None),
        }
    }

    /// How long the runner gives this step to find what it names.
    pub fn wait(&self) -> Duration {
        let ms = match self {
            Self::WaitForText {
                timeout_ms: Some(ms),
                ..
            } => *ms,
            _ => DEFAULT_STEP_WAIT_MS,
        };
        Duration::from_millis(u64::from(ms.min(MAX_STEP_WAIT_MS)))
    }
}

/// Refuse a script the runner should not start: too long, or a step whose
/// target, text or value is empty or too long.
pub fn check_steps(steps: &[TestStep]) -> Result<(), AppError> {
    if steps.len() > MAX_TEST_STEPS {
        return Err(AppError::Invalid(format!(
            "a test runs at most {MAX_TEST_STEPS} steps; test one flow at a time"
        )));
    }
    for (index, step) in steps.iter().enumerate() {
        let (target, value) = step.texts();
        if target.trim().is_empty() || target.chars().count() > MAX_STEP_TEXT_CHARS {
            return Err(AppError::Invalid(format!(
                "step {} needs a target or text of 1 to {MAX_STEP_TEXT_CHARS} characters",
                index + 1
            )));
        }
        if value.is_some_and(|value| value.chars().count() > MAX_STEP_VALUE_CHARS) {
            return Err(AppError::Invalid(format!(
                "step {} types more than {MAX_STEP_VALUE_CHARS} characters",
                index + 1
            )));
        }
        if let TestStep::WaitForText {
            timeout_ms: Some(ms),
            ..
        } = step
            && *ms > MAX_STEP_WAIT_MS
        {
            return Err(AppError::Invalid(format!(
                "step {} waits longer than {MAX_STEP_WAIT_MS} ms",
                index + 1
            )));
        }
    }
    Ok(())
}

/// The version a runner loads: exactly what the app's host would render.
#[derive(Debug, Clone, PartialEq)]
pub struct TestPage {
    /// The app.
    pub app_id: Uuid,
    /// The version under test.
    pub version: i32,
    /// Its body markup.
    pub html: String,
    /// Its stylesheet.
    pub css: String,
    /// Its script.
    pub js: String,
    /// Its manifest: image hosts the frame may load from, and the cell shape.
    pub manifest: AppManifest,
}

/// A bridge call the test answered with an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct BridgeFailure {
    /// The code the app's promise rejects with, as in the workspace.
    pub code: String,
    /// The message, safe to show.
    pub message: String,
}

/// The code a call a test declines to run on purpose rejects with.
pub const SKIPPED_IN_TEST: &str = "skipped_in_test";
/// The code a call test runs do not serve yet rejects with.
pub const NOT_IN_TEST: &str = "not_in_test";

/// What a bridge call answers: its result, or why it failed.
pub type BridgeFuture<'a> = Pin<Box<dyn Future<Output = Result<Value, BridgeFailure>> + Send + 'a>>;

/// Serves the bridge calls an app makes during a run. Object safe, so a
/// runner takes any bridge without knowing the service behind it.
pub trait TestBridge: Send + Sync {
    /// Answer `method` with `args`, as the app's host would.
    fn call<'a>(&'a self, method: &'a str, args: Value) -> BridgeFuture<'a>;
}

/// How serious a console message was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum ConsoleLevel {
    /// An error or an uncaught exception.
    Error,
    /// A warning.
    Warning,
    /// Anything else.
    Log,
}

/// One console message the app's frame printed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleEntry {
    /// How serious.
    pub level: ConsoleLevel,
    /// What it said.
    pub text: String,
}

/// What one step did, as the runner saw it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StepOutcome {
    /// Whether it did what it says.
    pub ok: bool,
    /// Why not, in plain words.
    pub error: Option<String>,
    /// The app's visible text after the step.
    pub visible_text: String,
}

/// What a runner reports.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RunTrace {
    /// Whether the app's frame loaded and its script ran.
    pub loaded: bool,
    /// The app's visible text once it loaded, before any step.
    pub loaded_text: String,
    /// One outcome per step it ran; a runner stops at the first failure.
    pub steps: Vec<StepOutcome>,
    /// The frame's console messages and uncaught errors.
    pub console: Vec<ConsoleEntry>,
    /// Requests the frame tried that were blocked.
    pub blocked_requests: Vec<String>,
}

/// A headless browser that runs apps for tests.
pub trait AppTestRunner: Send + Sync + 'static {
    /// Load `page`, answer its bridge calls through `bridge`, run `steps`
    /// in order and report what happened. Every network request but the
    /// manifest's image hosts is blocked.
    fn run<'a>(
        &'a self,
        page: &'a TestPage,
        steps: &'a [TestStep],
        bridge: &'a dyn TestBridge,
    ) -> impl Future<Output = Result<RunTrace, rootcause::Report>> + Send + 'a;
}

/// A row a test added.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct TestRow {
    /// Its database.
    pub database_id: Uuid,
    /// Its table.
    pub table_id: Uuid,
    /// The row.
    pub row_id: Uuid,
    /// The row as the app reads it, read back after the run; absent when it
    /// could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cells: Option<Map<String, Value>>,
}

/// A bridge call that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct FailedCall {
    /// The `workspace` method, such as readRows.
    pub method: String,
    /// The error the app got.
    pub error: String,
}

/// One step in the report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ReportedStep {
    /// Its number, from 1.
    pub number: usize,
    /// What it was.
    pub step: TestStep,
    /// Whether it worked; false for a step not run after an earlier failure.
    pub ok: bool,
    /// Why not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The app's visible text after it, shortened.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub visible_text: String,
}

/// What a test run found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct TestReport {
    /// The run; RemoveAppTestRows takes it.
    pub run_id: Uuid,
    /// The app.
    pub app_id: Uuid,
    /// The version tested.
    pub version: i32,
    /// Whether it loaded, every step worked, the console had no errors and
    /// no bridge call failed.
    pub passed: bool,
    /// The outcome in one plain sentence.
    pub summary: String,
    /// The app's visible text once it loaded, shortened.
    pub loaded_text: String,
    /// Each step and what it did.
    pub steps: Vec<ReportedStep>,
    /// Console errors and uncaught exceptions.
    pub console_errors: Vec<String>,
    /// Bridge calls that failed, with the error the app got.
    pub failed_calls: Vec<FailedCall>,
    /// What the app showed with workspace.toast.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub toasts: Vec<String>,
    /// What the test did not run on purpose or cannot run yet, such as a
    /// download or a contact lookup; not failures.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
    /// Requests the frame tried that were blocked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_requests: Vec<String>,
    /// The rows the flow added, read back through the same bridge. They are
    /// real rows, recorded against this run.
    pub test_rows: Vec<TestRow>,
}

/// What removing a run's rows did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RemovedTestRows {
    /// The run.
    pub run_id: Uuid,
    /// How many rows were deleted.
    pub removed: usize,
    /// Rows that could not be deleted, with why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_removed: Vec<String>,
}

/// What the bridge saw during one run.
#[derive(Debug, Default)]
struct BridgeLog {
    added: Vec<TestRow>,
    failed: Vec<FailedCall>,
    toasts: Vec<String>,
    skipped: Vec<String>,
    calls: usize,
}

/// Keep `text`, shortened, while `list` has room: a run cannot grow the
/// harness's memory however many calls its app makes.
fn keep(list: &mut Vec<String>, text: &str) {
    if list.len() < MAX_REPORT_ENTRIES {
        list.push(shortened(text, MAX_ENTRY_CHARS));
    }
}

/// Serves a run's bridge calls through the apps service, as the viewer
/// whose receipt it holds.
pub struct ViewerBridge<'s, Service> {
    service: &'s Service,
    receipt: EntityAccessReceipt<ViewAccessLevel>,
    manifest: AppManifest,
    log: Mutex<BridgeLog>,
}

fn failure(code: &str, message: impl Into<String>) -> BridgeFailure {
    BridgeFailure {
        code: code.to_owned(),
        message: message.into(),
    }
}

fn app_failure(error: AppError) -> BridgeFailure {
    let code = match &error {
        AppError::RateLimited => "rate_limited",
        AppError::Undeclared(_) => "undeclared",
        AppError::Invalid(_) | AppError::InvalidQuery { .. } => "invalid",
        AppError::NotFound | AppError::QueryNotFound(_) | AppError::ActionNotFound(_) => {
            "not_found"
        }
        _ => "failed",
    };
    failure(code, error.to_string())
}

fn parse<T: serde::de::DeserializeOwned>(method: &str, args: Value) -> Result<T, BridgeFailure> {
    serde_json::from_value(args).map_err(|error| failure("invalid", format!("{method}: {error}")))
}

fn json(value: impl Serialize) -> Result<Value, BridgeFailure> {
    serde_json::to_value(value).map_err(|error| failure("failed", error.to_string()))
}

#[derive(Deserialize)]
struct QueryArgs {
    name: String,
}

#[derive(Deserialize)]
struct ActionArgs {
    name: String,
    #[serde(default)]
    input: Map<String, Value>,
}

impl<'s, Service: AppService> ViewerBridge<'s, Service> {
    /// A bridge for one run of the version whose manifest is `manifest`.
    pub fn new(
        service: &'s Service,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        manifest: AppManifest,
    ) -> Self {
        Self {
            service,
            receipt,
            manifest,
            log: Mutex::new(BridgeLog::default()),
        }
    }

    fn with_log<T>(&self, use_log: impl FnOnce(&mut BridgeLog) -> T) -> T {
        // A poisoned log only means another call panicked mid-record; the
        // record is still the best account of the run.
        let mut log = match self.log.lock() {
            Ok(log) => log,
            Err(poisoned) => poisoned.into_inner(),
        };
        use_log(&mut log)
    }

    /// Whether this run added `row` to `table` of `database`: all three
    /// must match, so a row id seen in another table never counts.
    fn added(&self, database: Uuid, table: Uuid, row: Uuid) -> bool {
        self.with_log(|log| {
            log.added.iter().any(|added| {
                added.database_id == database && added.table_id == table && added.row_id == row
            })
        })
    }

    fn room_for_a_row(&self) -> Result<(), BridgeFailure> {
        if self.with_log(|log| log.added.len()) >= MAX_TEST_ROWS {
            return Err(failure(
                SKIPPED_IN_TEST,
                format!("A test adds at most {MAX_TEST_ROWS} rows."),
            ));
        }
        Ok(())
    }

    fn record_row(&self, database_id: Uuid, table_id: Uuid, row_id: Uuid) {
        self.with_log(|log| {
            log.added.push(TestRow {
                database_id,
                table_id,
                row_id,
                cells: None,
            });
        });
    }

    fn only_its_own_rows(
        &self,
        table: Option<(Uuid, Uuid)>,
        row: Option<Uuid>,
    ) -> Result<(), BridgeFailure> {
        match (table, row) {
            (Some((database, table)), Some(row)) if self.added(database, table, row) => Ok(()),
            _ => Err(failure(
                SKIPPED_IN_TEST,
                "A test changes only rows it added itself; add a row earlier in the flow and \
                 change that one.",
            )),
        }
    }

    fn skip(&self, what: String) -> Result<Value, BridgeFailure> {
        self.with_log(|log| keep(&mut log.skipped, &what));
        Ok(Value::Null)
    }

    /// The table a built-in addRow or updateRow run through runAction
    /// names, with its database: the input's, or the one `writes` declares
    /// for that table.
    fn built_in_table(&self, input: &Map<String, Value>) -> Option<(Uuid, Uuid)> {
        let table = input
            .get("tableId")
            .and_then(Value::as_str)
            .and_then(|id| id.parse::<Uuid>().ok())?;
        let database = input
            .get("databaseId")
            .and_then(Value::as_str)
            .and_then(|id| id.parse::<Uuid>().ok())
            .or_else(|| {
                self.manifest
                    .writes
                    .iter()
                    .find(|declared| declared.table_ids.contains(&table))
                    .map(|declared| declared.database_id)
            })?;
        Some((database, table))
    }

    async fn run_action(&self, args: ActionArgs) -> Result<Value, BridgeFailure> {
        let declared = self
            .manifest
            .actions
            .iter()
            .find(|action| action.name == args.name);
        let row_input = args
            .input
            .get("rowId")
            .and_then(Value::as_str)
            .and_then(|id| id.parse::<Uuid>().ok());
        let target = match declared {
            Some(action) => match action.kind {
                AppActionKind::CreateTask => {
                    return Err(failure(
                        SKIPPED_IN_TEST,
                        format!(
                            "A test does not create tasks, so the {} action was not run.",
                            action.name
                        ),
                    ));
                }
                AppActionKind::UpdateRow => {
                    self.only_its_own_rows(action.database_id.zip(action.table_id), row_input)?;
                    None
                }
                AppActionKind::AddRow => {
                    self.room_for_a_row()?;
                    action.database_id.zip(action.table_id)
                }
            },
            None if args.name == "updateRow" => {
                self.only_its_own_rows(self.built_in_table(&args.input), row_input)?;
                None
            }
            None if args.name == "addRow" => {
                self.room_for_a_row()?;
                self.built_in_table(&args.input)
            }
            // A named query, or a name the service refuses.
            None => None,
        };
        let run = self
            .service
            .run_action(
                self.receipt.clone(),
                &args.name,
                RunAppAction { input: args.input },
                // The test drives the app as its frame does for the viewer
                // (`POST /apps/{id}/actions/{name}`), with no acting agent.
                None,
            )
            .await
            .map_err(app_failure)?;
        if let Some(row) = run.row_id {
            match target {
                Some((database, table)) => self.record_row(database, table, row),
                None => self.with_log(|log| {
                    keep(
                        &mut log.skipped,
                        &format!(
                            "{} added row {row}, but the test could not tell its table, so \
                             RemoveAppTestRows will not remove it",
                            args.name
                        ),
                    );
                }),
            }
        }
        json(run)
    }

    async fn dispatch(&self, method: &str, args: Value) -> Result<Value, BridgeFailure> {
        match method {
            "runQuery" => {
                let args: QueryArgs = parse(method, args)?;
                json(
                    self.service
                        .run_query(self.receipt.clone(), &args.name)
                        .await
                        .map_err(app_failure)?,
                )
            }
            "readRows" => {
                let request: ReadAppRows = parse(method, args)?;
                json(
                    self.service
                        .read_rows(self.receipt.clone(), request)
                        .await
                        .map_err(app_failure)?,
                )
            }
            "addRow" => {
                let request: AddAppRow = parse(method, args)?;
                self.room_for_a_row()?;
                let (database, table) = (request.database_id, request.table_id);
                let written = self
                    .service
                    .add_row(self.receipt.clone(), request)
                    .await
                    .map_err(app_failure)?;
                if let Some(row) = written.row_id {
                    self.record_row(database, table, row);
                }
                json(written)
            }
            "updateRow" => {
                let request: UpdateAppRow = parse(method, args)?;
                self.only_its_own_rows(
                    Some((request.database_id, request.table_id)),
                    Some(request.row_id),
                )?;
                json(
                    self.service
                        .update_row(self.receipt.clone(), request)
                        .await
                        .map_err(app_failure)?,
                )
            }
            "runAction" => self.run_action(parse(method, args)?).await,
            "me" => json(
                self.service
                    .me(self.receipt.clone())
                    .await
                    .map_err(app_failure)?,
            ),
            "toast" => {
                let message = args
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                self.with_log(|log| keep(&mut log.toasts, &message));
                Ok(Value::Null)
            }
            "download" => {
                let name = args.get("name").and_then(Value::as_str).unwrap_or("a file");
                self.skip(format!(
                    "download of {name} (offered, not saved, in a test)"
                ))
            }
            "print" => self.skip("print (not printed in a test)".to_owned()),
            "copyText" => self.skip("copy to the clipboard (not copied in a test)".to_owned()),
            "createTask" | "createDocument" => Err(failure(
                SKIPPED_IN_TEST,
                format!("A test does not run {method}, so nothing was created."),
            )),
            "listTasks" | "listContacts" | "listCompanies" | "showFile" => Err(failure(
                NOT_IN_TEST,
                format!("{method} is not served in test runs yet; check it with a direct lookup."),
            )),
            other => Err(failure(
                "invalid",
                format!("workspace.{other} is not a workspace call"),
            )),
        }
    }

    fn finish(self) -> BridgeLog {
        match self.log.into_inner() {
            Ok(log) => log,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

impl<Service: AppService> TestBridge for ViewerBridge<'_, Service> {
    fn call<'a>(&'a self, method: &'a str, args: Value) -> BridgeFuture<'a> {
        Box::pin(async move {
            let calls = self.with_log(|log| {
                log.calls += 1;
                log.calls
            });
            let answer = if calls > MAX_BRIDGE_CALLS {
                Err(failure(
                    "rate_limited",
                    format!("A test answers at most {MAX_BRIDGE_CALLS} workspace calls."),
                ))
            } else if serde_json::to_vec(&args).map_or(usize::MAX, |bytes| bytes.len())
                > MAX_BRIDGE_ARGS_BYTES
            {
                Err(failure(
                    "invalid",
                    format!("{method}: its arguments are too large for a test"),
                ))
            } else {
                self.dispatch(method, args).await
            };
            if let Err(error) = &answer {
                self.with_log(|log| match error.code.as_str() {
                    SKIPPED_IN_TEST | NOT_IN_TEST => {
                        keep(&mut log.skipped, &format!("{method}: {}", error.message));
                    }
                    _ if log.failed.len() < MAX_REPORT_ENTRIES => log.failed.push(FailedCall {
                        method: shortened(method, MAX_ENTRY_CHARS),
                        error: shortened(&error.message, MAX_ENTRY_CHARS),
                    }),
                    _ => {}
                });
            }
            answer
        })
    }
}

/// `text` cut to `max` characters, marked when cut.
fn shortened(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push_str(" [...]");
    out
}

/// The report for `trace`, from the bridge's log.
fn report(
    run_id: Uuid,
    page: &TestPage,
    steps: &[TestStep],
    trace: RunTrace,
    log: BridgeLog,
    browser_error: Option<String>,
) -> TestReport {
    let reported: Vec<ReportedStep> = steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            let outcome = trace.steps.get(index);
            ReportedStep {
                number: index + 1,
                step: step.clone(),
                ok: outcome.is_some_and(|outcome| outcome.ok),
                error: match outcome {
                    Some(outcome) => outcome
                        .error
                        .as_deref()
                        .map(|error| shortened(error, MAX_ENTRY_CHARS)),
                    None if trace.loaded => {
                        Some("not run, after an earlier step failed".to_owned())
                    }
                    None => Some("not run: the app did not load".to_owned()),
                },
                visible_text: outcome
                    .map(|outcome| shortened(&outcome.visible_text, MAX_VISIBLE_TEXT_CHARS))
                    .unwrap_or_default(),
            }
        })
        .collect();
    let console_errors: Vec<String> = trace
        .console
        .iter()
        .filter(|entry| entry.level == ConsoleLevel::Error)
        .take(MAX_REPORT_ENTRIES)
        .map(|entry| shortened(&entry.text, MAX_ENTRY_CHARS))
        .collect();
    let blocked_requests: Vec<String> = trace
        .blocked_requests
        .iter()
        .take(MAX_REPORT_ENTRIES)
        .map(|url| shortened(url, MAX_ENTRY_CHARS))
        .collect();
    let steps_ok = reported.iter().filter(|step| step.ok).count();
    let passed = browser_error.is_none()
        && trace.loaded
        && steps_ok == reported.len()
        && console_errors.is_empty()
        && log.failed.is_empty();
    let summary = if let Some(error) = &browser_error {
        let rows = if log.added.is_empty() {
            String::new()
        } else {
            format!(
                " It had added {} test rows first; RemoveAppTestRows removes them.",
                log.added.len()
            )
        };
        format!(
            "Failed: the test browser stopped ({}).{rows}",
            shortened(error, MAX_ENTRY_CHARS)
        )
    } else if !trace.loaded {
        "The app did not load.".to_owned()
    } else {
        let mut parts = vec![format!("{steps_ok} of {} steps worked", reported.len())];
        if !console_errors.is_empty() {
            parts.push(format!("{} console errors", console_errors.len()));
        }
        if !log.failed.is_empty() {
            parts.push(format!("{} failed workspace calls", log.failed.len()));
        }
        if !log.added.is_empty() {
            parts.push(format!("{} test rows added", log.added.len()));
        }
        let verdict = if passed { "Passed" } else { "Failed" };
        format!("{verdict}: {}.", parts.join(", "))
    };
    TestReport {
        run_id,
        app_id: page.app_id,
        version: page.version,
        passed,
        summary,
        loaded_text: shortened(&trace.loaded_text, MAX_VISIBLE_TEXT_CHARS),
        steps: reported,
        console_errors,
        failed_calls: log.failed,
        toasts: log.toasts,
        skipped: log.skipped,
        blocked_requests,
        test_rows: log.added,
    }
}

/// The SQL that reads `rows` back from the table `sql_name` names.
fn read_back_sql(sql_name: &str, rows: &[Uuid]) -> String {
    let ids: Vec<String> = rows.iter().map(|row| format!("'{row}'")).collect();
    format!(
        "SELECT * FROM {sql_name} WHERE row_id IN ({})",
        ids.join(", ")
    )
}

/// One run's rows, kept so RemoveAppTestRows deletes exactly those.
#[derive(Debug, Clone)]
struct KeptRun {
    app_id: Uuid,
    user: String,
    rows: Vec<TestRow>,
    at: Instant,
}

/// Runs tests and keeps each run's rows for removal.
pub struct AppTester<Service, Data, Runner> {
    service: Arc<Service>,
    data: Arc<Data>,
    runner: Runner,
    runs: Mutex<HashMap<Uuid, KeptRun>>,
}

/// What [`AppTester`] offers the tools, object safe so the tools' context
/// can hold one or none whatever the runner is.
pub trait AppTesting: Send + Sync {
    /// Run `steps` in the current version of the receipt's app, as its
    /// viewer.
    fn test<'a>(
        &'a self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        steps: &'a [TestStep],
    ) -> Pin<Box<dyn Future<Output = Result<TestReport, AppError>> + Send + 'a>>;

    /// Delete the rows run `run_id` added, when the receipt's viewer ran it
    /// on that app.
    fn remove_rows<'a>(
        &'a self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        run_id: Uuid,
    ) -> Pin<Box<dyn Future<Output = Result<RemovedTestRows, AppError>> + Send + 'a>>;
}

fn viewer_of(
    receipt: &EntityAccessReceipt<ViewAccessLevel>,
) -> Result<(Uuid, MacroUserIdStr<'static>), AppError> {
    let app = receipt
        .entity()
        .entity_id
        .parse::<Uuid>()
        .map_err(|_| AppError::NotFound)?;
    let user = receipt
        .acting_user_id()
        .cloned()
        .ok_or(AppError::Forbidden)?;
    Ok((app, user))
}

impl<Service, Data, Runner> AppTester<Service, Data, Runner>
where
    Service: AppService,
    Data: AppData,
    Runner: AppTestRunner,
{
    /// A tester over `service` (which should write through [`OnBehalfOf`]),
    /// `data` (for removing test rows) and `runner`.
    pub fn new(service: Arc<Service>, data: Arc<Data>, runner: Runner) -> Self {
        Self {
            service,
            data,
            runner,
            runs: Mutex::new(HashMap::new()),
        }
    }

    fn runs(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, KeptRun>> {
        match self.runs.lock() {
            Ok(runs) => runs,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Run `steps` in the receipt's app at its current version.
    #[tracing::instrument(
        name = "apps.test",
        skip_all,
        fields(app_id = %receipt.entity().entity_id, steps = steps.len(), run_id, passed),
        err
    )]
    pub async fn run_test(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        steps: &[TestStep],
    ) -> Result<TestReport, AppError> {
        check_steps(steps)?;
        let (_, user) = viewer_of(&receipt)?;
        let detail = self.service.get(receipt.clone()).await?;
        if !detail.consented {
            return Err(AppError::Undeclared(
                "the person has not allowed this version of the app yet, so it cannot run; ask \
                 them to open it and allow it, then test again"
                    .to_owned(),
            ));
        }
        let page = TestPage {
            app_id: detail.id,
            version: detail.version,
            html: detail.source.html,
            css: detail.source.css,
            js: detail.source.js,
            manifest: detail.manifest,
        };
        let run_id = Uuid::now_v7();
        tracing::Span::current().record("run_id", tracing::field::display(run_id));
        let bridge = ViewerBridge::new(
            self.service.as_ref(),
            receipt.clone(),
            page.manifest.clone(),
        );
        // A browser that fails or times out still leaves its bridge log: the
        // rows it added are reported and kept for RemoveAppTestRows.
        let (trace, browser_error) = match self.runner.run(&page, steps, &bridge).await {
            Ok(trace) => (trace, None),
            Err(error) => {
                tracing::warn!(error = ?error, "the app test browser failed");
                (RunTrace::default(), Some(error.to_string()))
            }
        };
        let log = bridge.finish();
        let mut report = report(run_id, &page, steps, trace, log, browser_error);
        tracing::Span::current().record("passed", report.passed);
        self.read_back(&receipt, &user, &page.manifest, &mut report.test_rows)
            .await;
        if !report.test_rows.is_empty() {
            let mut runs = self.runs();
            runs.retain(|_, run| run.at.elapsed() < TEST_RUN_KEPT);
            if runs.len() >= MAX_KEPT_RUNS
                && let Some(oldest) = runs.iter().min_by_key(|(_, run)| run.at).map(|(id, _)| *id)
            {
                runs.remove(&oldest);
            }
            runs.insert(
                run_id,
                KeptRun {
                    app_id: page.app_id,
                    user: user.as_ref().to_owned(),
                    rows: report.test_rows.clone(),
                    at: Instant::now(),
                },
            );
        }
        Ok(report)
    }

    /// Fill in each test row's cells by reading it back through the same
    /// service the app reads with. A read that fails leaves the cells out.
    async fn read_back(
        &self,
        receipt: &EntityAccessReceipt<ViewAccessLevel>,
        user: &MacroUserIdStr<'static>,
        manifest: &AppManifest,
        rows: &mut [TestRow],
    ) {
        if rows.is_empty() {
            return;
        }
        let samples: Vec<TableSample> = self
            .service
            .sample_tables(user, manifest)
            .await
            .inspect_err(|error| tracing::warn!(error = ?error, "test rows could not be sampled"))
            .unwrap_or_default();
        let mut tables: BTreeMap<(Uuid, Uuid), Vec<Uuid>> = BTreeMap::new();
        for row in rows.iter() {
            tables
                .entry((row.database_id, row.table_id))
                .or_default()
                .push(row.row_id);
        }
        for ((database, table), ids) in tables {
            let Some(sample) = samples
                .iter()
                .find(|sample| sample.database_id == database && sample.table_id == table)
            else {
                continue;
            };
            let read: Result<AppRows, AppError> = self
                .service
                .read_rows(
                    receipt.clone(),
                    ReadAppRows {
                        database_id: database,
                        sql: read_back_sql(&sample.sql_name, &ids),
                    },
                )
                .await;
            let Ok(read) = read.inspect_err(
                |error| tracing::warn!(error = ?error, "test rows could not be read back"),
            ) else {
                continue;
            };
            for (row_id, cells) in read.row_ids.iter().zip(read.rows) {
                if let Some(row) = rows
                    .iter_mut()
                    .find(|row| row.row_id.to_string() == *row_id)
                {
                    row.cells = Some(cells);
                }
            }
        }
    }

    /// Delete the rows run `run_id` added, as the viewer, when they ran it
    /// on the receipt's app.
    #[tracing::instrument(name = "apps.test.remove_rows", skip_all, fields(%run_id), err)]
    pub async fn remove_test_rows(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        run_id: Uuid,
    ) -> Result<RemovedTestRows, AppError> {
        let (app, user) = viewer_of(&receipt)?;
        let run = self
            .runs()
            .get(&run_id)
            .filter(|run| {
                run.app_id == app && run.user == user.as_ref() && run.at.elapsed() < TEST_RUN_KEPT
            })
            .cloned()
            .ok_or_else(|| {
                AppError::Invalid(
                    "no test run of this app by you with that id has rows to remove (runs are \
                     kept for a day); remove the rows in the table instead"
                        .to_owned(),
                )
            })?;
        let mut tables: BTreeMap<(Uuid, Uuid), Vec<Uuid>> = BTreeMap::new();
        for row in &run.rows {
            tables
                .entry((row.database_id, row.table_id))
                .or_default()
                .push(row.row_id);
        }
        let mut removed = 0;
        let mut not_removed = Vec::new();
        for ((database, table), ids) in tables {
            match self.data.delete_rows(&user, database, table, &ids).await {
                Ok(count) => removed += count,
                Err(error) => {
                    not_removed.push(format!("{} rows of table {table}: {error}", ids.len()))
                }
            }
        }
        if not_removed.is_empty() {
            self.runs().remove(&run_id);
        }
        Ok(RemovedTestRows {
            run_id,
            removed,
            not_removed,
        })
    }
}

impl<Service, Data, Runner> AppTesting for AppTester<Service, Data, Runner>
where
    Service: AppService,
    Data: AppData,
    Runner: AppTestRunner,
{
    fn test<'a>(
        &'a self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        steps: &'a [TestStep],
    ) -> Pin<Box<dyn Future<Output = Result<TestReport, AppError>> + Send + 'a>> {
        Box::pin(self.run_test(receipt, steps))
    }

    fn remove_rows<'a>(
        &'a self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
        run_id: Uuid,
    ) -> Pin<Box<dyn Future<Output = Result<RemovedTestRows, AppError>> + Send + 'a>> {
        Box::pin(self.remove_test_rows(receipt, run_id))
    }
}

/// An [`AppData`] whose writes are made by `bot` acting for the person, as
/// the AI's own tool writes are: the person's row-triggered routines never
/// start for them. The tester's service writes through it, so a test row
/// never sets off a routine that sends something outside.
pub struct OnBehalfOf<Data> {
    inner: Data,
    bot: BotId,
}

impl<Data> OnBehalfOf<Data> {
    /// `inner`, writing as `bot` for the person.
    pub fn new(inner: Data, bot: BotId) -> Self {
        Self { inner, bot }
    }
}

impl<Data: AppData> AppData for OnBehalfOf<Data> {
    async fn openable_databases(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> Result<Vec<OpenableDatabase>, rootcause::Report> {
        self.inner.openable_databases(user).await
    }

    async fn read_rows(
        &self,
        user: &MacroUserIdStr<'static>,
        database: Uuid,
        tables: &[Uuid],
        sql: &str,
    ) -> Result<AppRows, AppDataError> {
        self.inner.read_rows(user, database, tables, sql).await
    }

    async fn write_row(
        &self,
        user: &MacroUserIdStr<'static>,
        _acting_bot: Option<BotId>,
        database: Uuid,
        write: RowWrite,
    ) -> Result<Option<Uuid>, AppDataError> {
        self.inner
            .write_row(user, Some(self.bot), database, write)
            .await
    }

    async fn sample_tables(
        &self,
        user: &MacroUserIdStr<'static>,
        tables: &[(Uuid, Uuid)],
        labeled: bool,
    ) -> Result<Vec<TableSample>, AppDataError> {
        self.inner.sample_tables(user, tables, labeled).await
    }

    async fn can_edit_database(
        &self,
        user: &MacroUserIdStr<'static>,
        database: Uuid,
    ) -> Result<bool, AppDataError> {
        self.inner.can_edit_database(user, database).await
    }

    async fn share_database_with_team(
        &self,
        user: &MacroUserIdStr<'static>,
        database: Uuid,
        level: DataShareLevel,
    ) -> Result<(), DataShareSkip> {
        self.inner
            .share_database_with_team(user, database, level)
            .await
    }

    async fn rows_with_key(
        &self,
        user: &MacroUserIdStr<'static>,
        database: Uuid,
        table: Uuid,
        column: Uuid,
        key: &models_databases::CellValue,
    ) -> Result<Vec<Uuid>, AppDataError> {
        self.inner
            .rows_with_key(user, database, table, column, key)
            .await
    }

    async fn delete_rows(
        &self,
        user: &MacroUserIdStr<'static>,
        database: Uuid,
        table: Uuid,
        rows: &[Uuid],
    ) -> Result<usize, AppDataError> {
        self.inner.delete_rows(user, database, table, rows).await
    }
}

#[cfg(test)]
mod test;
