//! Workers tools are registered directly, teach the model the code
//! contract, and never allow a version.

mod turns;

use std::sync::Mutex;

use ai_toolset::{AsyncTool, RequestContext, ServiceContext};
use chrono::Utc;
use entity_access::domain::models::{
    EditAccessLevel, EntityAccessReceipt, OwnerAccessLevel, ViewAccessLevel,
};
use entity_access::domain::ports::NoOpEntityAccessService;
use serde_json::json;

use super::*;
use crate::domain::models::{
    CreateWorker as Create, UpdateWorker, WorkerControls, WorkerSummary, WorkerVersionSummary,
};
use crate::domain::run::models::{RunProfile, RunStatus};

struct UncalledService;

impl WorkerService for UncalledService {
    async fn create(
        &self,
        _: MacroUserIdStr<'static>,
        _: Create,
    ) -> Result<WorkerDetail, WorkerError> {
        unreachable!("registration never calls a service")
    }
    async fn get(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<WorkerDetail, WorkerError> {
        unreachable!("registration never calls a service")
    }
    async fn update(
        &self,
        _: EntityAccessReceipt<EditAccessLevel>,
        _: UpdateWorker,
    ) -> Result<WorkerDetail, WorkerError> {
        unreachable!("registration never calls a service")
    }
    async fn versions(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<Vec<WorkerVersionSummary>, WorkerError> {
        unreachable!("registration never calls a service")
    }
    async fn version(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: i32,
    ) -> Result<crate::domain::models::WorkerVersionDetail, WorkerError> {
        unreachable!("registration never calls a service")
    }
    async fn restore(
        &self,
        _: EntityAccessReceipt<EditAccessLevel>,
        _: i32,
    ) -> Result<WorkerDetail, WorkerError> {
        unreachable!("registration never calls a service")
    }
    async fn delete(&self, _: EntityAccessReceipt<OwnerAccessLevel>) -> Result<(), WorkerError> {
        unreachable!("registration never calls a service")
    }
    async fn list(&self, _: MacroUserIdStr<'static>) -> Result<Vec<WorkerSummary>, WorkerError> {
        unreachable!("registration never calls a service")
    }
    async fn consent(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: i32,
        _: bool,
    ) -> Result<WorkerDetail, WorkerError> {
        unreachable!("tools never allow a version")
    }
    async fn support_seat(&self, _: MacroUserIdStr<'static>) -> Result<bool, WorkerError> {
        unreachable!("registration never calls a service")
    }
    async fn controls(&self, _: MacroUserIdStr<'static>) -> Result<WorkerControls, WorkerError> {
        unreachable!("registration never calls a service")
    }
    async fn set_controls(
        &self,
        _: MacroUserIdStr<'static>,
        _: WorkerControls,
    ) -> Result<WorkerControls, WorkerError> {
        unreachable!("registration never calls a service")
    }
}

const NAMES: [&str; 5] = [
    "CreateWorker",
    "ReadWorker",
    "EditWorker",
    "RunWorker",
    "ListWorkerRuns",
];

#[test]
fn every_worker_tool_runs_without_a_review() {
    let tools = workers_toolset::<UncalledService, NoOpEntityAccessService, AgentRuns>();
    assert!(tools.user_tools.is_empty());
    assert_eq!(tools.tools.len(), NAMES.len());
    for name in NAMES {
        assert!(tools.tools.contains_key(name), "{name}");
    }
}

#[test]
fn no_tool_allows_a_version() {
    let tools = workers_toolset::<UncalledService, NoOpEntityAccessService, McpRuns>();
    for name in tools.tools.keys() {
        let lower = name.to_lowercase();
        assert!(
            !lower.contains("consent") && !lower.contains("allow") && !lower.contains("approve"),
            "{name}"
        );
    }
}

#[test]
fn writing_tools_carry_the_code_contract() {
    for schema in [
        serde_json::to_value(schemars::schema_for!(CreateWorker)).unwrap(),
        serde_json::to_value(schemars::schema_for!(EditWorker)).unwrap(),
    ] {
        let description = schema["description"].as_str().unwrap();
        for needle in [
            "export async function main({ input, worker })",
            "worker.rows.read(databaseId, sql)",
            "worker.rows.add(databaseId, tableId, cells)",
            "worker.rows.update(databaseId, tableId, rowId, cells)",
            "no `macro` SDK",
            "manifest",
            "can never allow or approve",
        ] {
            assert!(description.contains(needle), "{needle}: {description}");
        }
    }
    let run = serde_json::to_value(schemars::schema_for!(RunWorker)).unwrap();
    let description = run["description"].as_str().unwrap();
    assert!(description.contains("cannot allow"), "{description}");
}

#[test]
fn create_takes_the_manifest_and_sharing() {
    let tool: CreateWorker = serde_json::from_value(json!({
        "name": "Lead follow-up",
        "source": "export async function main({ input, worker }) { return 1 }",
        "manifest": {
            "reads": [{"databaseId": "00000000-0000-0000-0000-000000000001",
                       "tableIds": ["00000000-0000-0000-0000-000000000002"]}],
        },
        "sharing": "team",
    }))
    .unwrap();
    let manifest: WorkerManifest = tool.manifest.clone().into();
    assert_eq!(manifest.reads.len(), 1);
    assert!(manifest.writes.is_empty());
    assert_eq!(
        tool.sharing.map(crate::domain::models::WorkerSharing::from),
        Some(crate::domain::models::WorkerSharing::Team)
    );
    // A manifest is required: a worker never saves without saying what it reaches.
    assert!(serde_json::from_value::<CreateWorker>(json!({"name": "x", "source": "y"})).is_err());
}

#[test]
fn edit_keeps_what_is_left_out_and_guards_the_base() {
    let tool: EditWorker = serde_json::from_value(json!({
        "workerId": "00000000-0000-0000-0000-000000000001",
        "baseVersion": 3,
        "note": "Skip leads without an email",
        "source": "export async function main() {}",
    }))
    .unwrap();
    let update = tool.update();
    assert_eq!(update.base_version, Some(3));
    assert!(update.manifest.is_none());
    assert!(update.name.is_none());
    assert!(update.sharing.is_none(), "tools never change sharing");
    assert_eq!(update.note.as_deref(), Some("Skip leads without an email"));
    assert!(
        serde_json::from_value::<EditWorker>(json!({
            "workerId": "00000000-0000-0000-0000-000000000001",
            "note": "no base",
        }))
        .is_err(),
        "baseVersion is required"
    );
}

#[test]
fn a_run_records_its_hosts_trigger_at_depth_zero() {
    let tool: RunWorker = serde_json::from_value(json!({
        "workerId": "00000000-0000-0000-0000-000000000001",
    }))
    .unwrap();
    assert_eq!(tool.input, serde_json::Value::Null);
    let agent = tool.start::<AgentRuns>(bot_id::BotId::TEST_A, None);
    assert_eq!(agent.trigger, RunTrigger::Manual);
    assert_eq!(agent.depth, 0);
    assert_eq!(
        tool.start::<McpRuns>(bot_id::BotId::TEST_A, None).trigger,
        RunTrigger::Mcp
    );
    assert_eq!(
        tool.start::<AgentRuns>(bot_id::BotId::TEST_A, Some(4))
            .version,
        Some(4)
    );
}

#[test]
fn a_run_the_tool_asks_for_acts_for_the_calling_agent() {
    let tool: RunWorker = serde_json::from_value(json!({
        "workerId": "00000000-0000-0000-0000-000000000001",
    }))
    .unwrap();

    let run = tool.start::<AgentRuns>(bot_id::BotId::TEST_B, None);

    assert_eq!(
        run.program,
        crate::domain::run::models::RunProgram {
            agent: Some(bot_id::BotId::TEST_B),
            routine_id: None,
        }
    );
}

#[test]
fn a_list_limit_stays_in_range() {
    let list = |limit: Option<usize>| ListWorkerRuns {
        worker_id: Uuid::nil(),
        run_id: None,
        limit,
    };
    assert_eq!(list(None).limit(), list_worker_runs::DEFAULT_LISTED_RUNS);
    assert_eq!(list(Some(0)).limit(), 1);
    assert_eq!(list(Some(500)).limit(), list_worker_runs::MAX_LISTED_RUNS);
}

fn run(worker_id: Uuid, logs: &str) -> WorkerRun {
    WorkerRun {
        id: Uuid::now_v7(),
        worker_id,
        version: 2,
        team_id: None,
        run_as: "macro|ada@example.com".to_owned(),
        trigger: RunTrigger::Mcp,
        routine_id: None,
        profile: RunProfile::Interactive,
        status: RunStatus::Succeeded,
        input: Some(json!({"limit": 3})),
        result: Some(json!({"added": 3})),
        error: None,
        logs: Some(logs.to_owned()),
        truncated: false,
        api_calls: 4,
        created_at: Utc::now(),
        finished_at: Some(Utc::now()),
        duration_ms: Some(812),
    }
}

#[test]
fn a_long_log_is_cut_on_a_character_boundary() {
    let tool = ToolRun::cut(run(Uuid::nil(), &"é".repeat(10)), 13, None);
    assert_eq!(tool.logs.as_deref(), Some("éééééé"));
    assert!(tool.truncated);
    assert_eq!(tool.status, "succeeded");
    assert_eq!(tool.trigger, "mcp");
    assert_eq!(tool.result.as_deref(), Some(r#"{"added":3}"#));
}

#[test]
fn undeclared_tells_the_model_to_send_the_person_to_allow_it() {
    let error = tool_error(WorkerError::Undeclared("allow this worker".to_owned()));
    assert!(error.description.contains("Allow"), "{}", error.description);
    assert!(
        error.description.contains("cannot allow it for them"),
        "{}",
        error.description
    );
}

/// Records what the tools ask of the run port.
#[derive(Default)]
struct RecordingRuns {
    started: Mutex<Vec<(Uuid, RunAs, StartRun)>>,
    listed: Vec<WorkerRun>,
}

#[async_trait]
impl WorkerRuns for RecordingRuns {
    async fn run(
        &self,
        worker_id: Uuid,
        run_as: RunAs,
        request: StartRun,
    ) -> Result<WorkerRun, WorkerError> {
        self.started
            .lock()
            .unwrap()
            .push((worker_id, run_as, request));
        Ok(run(worker_id, "ok"))
    }
    async fn runs(
        &self,
        _: Uuid,
        _: MacroUserIdStr<'static>,
    ) -> Result<Vec<WorkerRun>, WorkerError> {
        Ok(self.listed.clone())
    }
    async fn get_run(
        &self,
        run_id: Uuid,
        _: MacroUserIdStr<'static>,
    ) -> Result<WorkerRun, WorkerError> {
        self.listed
            .iter()
            .find(|run| run.id == run_id)
            .cloned()
            .ok_or(WorkerError::NotFound)
    }
}

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str("macro|ada@example.com").unwrap()
}

fn context<Origin: RunOrigin>(
    runs: Arc<RecordingRuns>,
) -> ServiceContext<WorkersToolContext<UncalledService, NoOpEntityAccessService, Origin>> {
    ServiceContext(
        WorkersToolContext::new(Arc::new(UncalledService), Arc::new(NoOpEntityAccessService))
            .with_runs(runs)
            .with_origin::<Origin>(),
    )
}

#[tokio::test]
async fn run_worker_runs_as_the_caller_with_the_mcp_trigger() {
    let runs = Arc::new(RecordingRuns::default());
    let worker_id = Uuid::now_v7();
    let tool = RunWorker {
        worker_id,
        input: json!({"limit": 3}),
    };
    let result = tool
        .call(
            context::<McpRuns>(runs.clone()),
            RequestContext::new(user()).with_attended(true),
        )
        .await
        .unwrap();
    assert_eq!(result.status, "succeeded");
    let started = runs.started.lock().unwrap();
    let (id, run_as, request) = &started[0];
    assert_eq!(*id, worker_id);
    assert_eq!(*run_as, RunAs::Caller(user()));
    assert_eq!(request.trigger, RunTrigger::Mcp);
    assert_eq!(request.input, json!({"limit": 3}));
}

#[tokio::test]
async fn list_worker_runs_limits_and_refuses_another_workers_run() {
    let worker_id = Uuid::now_v7();
    let listed: Vec<WorkerRun> = (0..12).map(|_| run(worker_id, "ok")).collect();
    let first = listed[0].id;
    let runs = Arc::new(RecordingRuns {
        started: Mutex::default(),
        listed,
    });
    let all = ListWorkerRuns {
        worker_id,
        run_id: None,
        limit: None,
    }
    .call(
        context::<AgentRuns>(runs.clone()),
        RequestContext::new(user()),
    )
    .await
    .unwrap();
    assert_eq!(all.runs.len(), list_worker_runs::DEFAULT_LISTED_RUNS);
    let one = ListWorkerRuns {
        worker_id,
        run_id: Some(first),
        limit: None,
    }
    .call(
        context::<AgentRuns>(runs.clone()),
        RequestContext::new(user()),
    )
    .await
    .unwrap();
    assert_eq!(one.runs[0].run_id, first);
    let other = ListWorkerRuns {
        worker_id: Uuid::now_v7(),
        run_id: Some(first),
        limit: None,
    }
    .call(context::<AgentRuns>(runs), RequestContext::new(user()))
    .await;
    assert!(other.is_err());
}

#[tokio::test]
async fn a_host_without_a_sandbox_says_so() {
    let error = NoWorkerRuns
        .run(
            Uuid::nil(),
            RunAs::Caller(user()),
            StartRun {
                program: crate::domain::run::models::RunProgram::default(),
                input: serde_json::Value::Null,
                trigger: RunTrigger::Manual,
                depth: 0,
                version: None,
            },
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("workspace"), "{error}");
}

#[tokio::test]
async fn a_host_hands_its_runs_over_or_keeps_running_off() {
    let off = WorkersToolContext::new(Arc::new(UncalledService), Arc::new(NoOpEntityAccessService))
        .with_optional_runs(None);
    let error = RunWorker {
        worker_id: Uuid::now_v7(),
        input: serde_json::Value::Null,
    }
    .call(
        ServiceContext(off),
        RequestContext::new(user()).with_attended(true),
    )
    .await
    .unwrap_err();
    assert!(
        error.description.contains("not available"),
        "{}",
        error.description
    );

    let runs = Arc::new(RecordingRuns::default());
    let on = WorkersToolContext::new(Arc::new(UncalledService), Arc::new(NoOpEntityAccessService))
        .with_optional_runs(Some(runs.clone()));
    RunWorker {
        worker_id: Uuid::now_v7(),
        input: serde_json::Value::Null,
    }
    .call(
        ServiceContext(on),
        RequestContext::new(user()).with_attended(true),
    )
    .await
    .unwrap();
    assert_eq!(runs.started.lock().unwrap().len(), 1);
}
