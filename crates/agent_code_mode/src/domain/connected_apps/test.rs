use super::*;
use crate::domain::ExecutionRecord;
use ai_toolset::actor::ToolActor;
use entity_access::domain::models::EntityType;
use macro_user_id::cowlike::CowLike;
use std::sync::Mutex;

struct Store(Mutex<Option<ExecutionRecord>>);

#[async_trait]
impl ExecutionStore for Store {
    async fn create(&self, _: AgentSessionId, _: &ExecutionRecord) -> Result<(), CodeModeError> {
        unreachable!("connected apps never create executions")
    }

    async fn save(&self, _: AgentSessionId, _: &ExecutionRecord) -> Result<(), CodeModeError> {
        unreachable!("connected apps never save executions")
    }

    async fn get(
        &self,
        _: AgentSessionId,
        execution: ExecutionId,
    ) -> Result<ExecutionRecord, CodeModeError> {
        self.0
            .lock()
            .unwrap()
            .clone()
            .filter(|record| record.execution_id == execution)
            .ok_or(CodeModeError::NotFound)
    }
}

struct Turns(Option<macro_uuid::Uuid>);

#[async_trait]
impl ExecutionTurns for Turns {
    async fn active(&self, _: AgentSessionId) -> Result<Option<macro_uuid::Uuid>, CodeModeError> {
        Ok(self.0)
    }
}

/// Records every use it is handed and answers one fixed app. Its session is
/// owned by owner@example.com and prompted by asker@example.com.
#[derive(Default)]
struct Apps(Mutex<Vec<(AgentSessionId, String)>>);

#[async_trait]
impl ConnectedAppTools for Apps {
    async fn accounts(&self, _: AgentSessionId) -> Result<SessionAccounts, CodeModeError> {
        Ok(SessionAccounts {
            owner: MacroUserIdStr::parse_from_str("macro|owner@example.com")
                .unwrap()
                .into_owned(),
            requester: Some(
                MacroUserIdStr::parse_from_str("macro|asker@example.com")
                    .unwrap()
                    .into_owned(),
            ),
        })
    }

    async fn apps(&self, usage: &ConnectedAppUse) -> Result<Vec<ConnectedApp>, CodeModeError> {
        self.0
            .lock()
            .unwrap()
            .push((usage.session, usage.user.to_string()));
        Ok(vec![
            ConnectedApp {
                kind: ConnectedAppKind::App,
                key: "slack".into(),
                name: "Slack".into(),
            },
            ConnectedApp {
                kind: ConnectedAppKind::Custom,
                key: "0123456789abcdef".into(),
                name: "Internal wiki".into(),
            },
        ])
    }

    async fn tools(
        &self,
        _: &ConnectedAppUse,
        app: &ConnectedAppRef,
    ) -> Result<Vec<ConnectedTool>, CodeModeError> {
        if app.key != "slack" {
            return Err(CodeModeError::Unavailable);
        }
        Ok(vec![
            ConnectedTool {
                name: "list_channels".into(),
                description: Some("List Slack channels".into()),
                input_schema: serde_json::json!({"type": "object"}),
            },
            ConnectedTool {
                name: "send_message".into(),
                description: Some("Send a message to a Slack channel".into()),
                input_schema: serde_json::json!({"type": "object"}),
            },
        ])
    }

    async fn call(
        &self,
        usage: &ConnectedAppUse,
        app: &ConnectedAppRef,
        call: CallConnectedTool,
    ) -> Result<ConnectedToolResult, CodeModeError> {
        self.0
            .lock()
            .unwrap()
            .push((usage.session, usage.user.to_string()));
        Ok(ConnectedToolResult {
            is_error: false,
            content: vec![serde_json::json!({
                "type": "text",
                "text": format!("{} {} {}", app.key, call.tool, call.arguments["channel"]),
            })],
            structured_content: None,
        })
    }

    async fn discover(
        &self,
        _: &ConnectedAppUse,
        _: DiscoveryRequest,
    ) -> Result<DiscoverConnectorsResponse, CodeModeError> {
        unreachable!("these tests never discover")
    }

    async fn add_server(
        &self,
        _: &ConnectedAppUse,
        _: ConnectMcpServer,
    ) -> Result<ConnectMcpServerResponse, CodeModeError> {
        unreachable!("these tests never add servers")
    }
}

#[tokio::test]
async fn a_running_execution_of_the_active_turn_calls_as_its_approved_account() {
    let session = AgentSessionId::new_from_uuid(macro_uuid::Uuid::from_u128(7));
    let execution = ExecutionId::mint();
    let caller = MacroUserIdStr::parse_from_str("macro|owner@example.com")
        .unwrap()
        .into_owned();
    let apps = Arc::new(Apps::default());
    let service = ConnectedAppService::new(
        Arc::new(Store(Mutex::new(Some(ExecutionRecord {
            execution_id: execution,
            acting_as: Some(ToolActor::Owner),
            turn_id: Some(macro_uuid::Uuid::from_u128(1)),
            source: "export async function main() {}".into(),
            status: ExecutionStatus::Running,
            result: None,
            error: None,
            calls: Vec::new(),
            activity: Vec::new(),
            activity_truncated: false,
            deadline: None,
        })))),
        Arc::new(Turns(Some(macro_uuid::Uuid::from_u128(1)))),
        apps.clone(),
    );
    let access = EntityAccessReceipt::<EditAccessLevel>::dangerously_assert_authenticated_user(
        caller.clone(),
        &session.to_string(),
        EntityType::AgentSession,
    );

    let result = service
        .call(
            &access,
            &caller,
            execution,
            ConnectedAppRef {
                kind: ConnectedAppKind::App,
                key: "slack".into(),
            },
            CallConnectedTool {
                tool: "send_message".into(),
                arguments: serde_json::json!({"channel": "general"})
                    .as_object()
                    .unwrap()
                    .clone(),
            },
        )
        .await
        .unwrap();

    assert_eq!(
        result.content,
        vec![serde_json::json!({"type": "text", "text": "slack send_message \"general\""})]
    );
    assert_eq!(
        *apps.0.lock().unwrap(),
        vec![(session, "macro|owner@example.com".to_owned())]
    );
}

#[tokio::test]
async fn a_finished_execution_or_an_ended_turn_reaches_no_app() {
    let session = AgentSessionId::new_from_uuid(macro_uuid::Uuid::from_u128(7));
    let execution = ExecutionId::mint();
    let caller = MacroUserIdStr::parse_from_str("macro|owner@example.com")
        .unwrap()
        .into_owned();
    let access = EntityAccessReceipt::<EditAccessLevel>::dangerously_assert_authenticated_user(
        caller.clone(),
        &session.to_string(),
        EntityType::AgentSession,
    );
    let record = ExecutionRecord {
        execution_id: execution,
        acting_as: Some(ToolActor::Requester),
        turn_id: Some(macro_uuid::Uuid::from_u128(1)),
        source: "export async function main() {}".into(),
        status: ExecutionStatus::Succeeded,
        result: None,
        error: None,
        calls: Vec::new(),
        activity: Vec::new(),
        activity_truncated: false,
        deadline: None,
    };
    let apps = Arc::new(Apps::default());

    let finished = ConnectedAppService::new(
        Arc::new(Store(Mutex::new(Some(record.clone())))),
        Arc::new(Turns(Some(macro_uuid::Uuid::from_u128(1)))),
        apps.clone(),
    )
    .apps(&access, &caller, execution)
    .await;
    let ended = ConnectedAppService::new(
        Arc::new(Store(Mutex::new(Some(ExecutionRecord {
            status: ExecutionStatus::Running,
            ..record
        })))),
        Arc::new(Turns(Some(macro_uuid::Uuid::from_u128(2)))),
        apps.clone(),
    )
    .apps(&access, &caller, execution)
    .await;

    assert!(matches!(finished, Err(CodeModeError::Forbidden)));
    assert!(matches!(ended, Err(CodeModeError::Forbidden)));
    assert!(apps.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_caller_holding_another_account_than_the_execution_spends_nothing() {
    let session = AgentSessionId::new_from_uuid(macro_uuid::Uuid::from_u128(7));
    let execution = ExecutionId::mint();
    let owner = MacroUserIdStr::parse_from_str("macro|owner@example.com")
        .unwrap()
        .into_owned();
    let apps = Arc::new(Apps::default());
    let service = ConnectedAppService::new(
        Arc::new(Store(Mutex::new(Some(ExecutionRecord {
            execution_id: execution,
            acting_as: Some(ToolActor::Requester),
            turn_id: Some(macro_uuid::Uuid::from_u128(1)),
            source: "export async function main() {}".into(),
            status: ExecutionStatus::Running,
            result: None,
            error: None,
            calls: Vec::new(),
            activity: Vec::new(),
            activity_truncated: false,
            deadline: None,
        })))),
        Arc::new(Turns(Some(macro_uuid::Uuid::from_u128(1)))),
        apps.clone(),
    );
    let access = EntityAccessReceipt::<EditAccessLevel>::dangerously_assert_authenticated_user(
        owner.clone(),
        &session.to_string(),
        EntityType::AgentSession,
    );

    let refused = service.apps(&access, &owner, execution).await;

    assert!(matches!(refused, Err(CodeModeError::Forbidden)));
    assert!(apps.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_search_ranks_tools_across_apps_and_reports_apps_it_could_not_read() {
    let session = AgentSessionId::new_from_uuid(macro_uuid::Uuid::from_u128(7));
    let execution = ExecutionId::mint();
    let caller = MacroUserIdStr::parse_from_str("macro|owner@example.com")
        .unwrap()
        .into_owned();
    let service = ConnectedAppService::new(
        Arc::new(Store(Mutex::new(Some(ExecutionRecord {
            execution_id: execution,
            acting_as: Some(ToolActor::Owner),
            turn_id: Some(macro_uuid::Uuid::from_u128(1)),
            source: "export async function main() {}".into(),
            status: ExecutionStatus::Running,
            result: None,
            error: None,
            calls: Vec::new(),
            activity: Vec::new(),
            activity_truncated: false,
            deadline: None,
        })))),
        Arc::new(Turns(Some(macro_uuid::Uuid::from_u128(1)))),
        Arc::new(Apps::default()),
    );
    let access = EntityAccessReceipt::<EditAccessLevel>::dangerously_assert_authenticated_user(
        caller.clone(),
        &session.to_string(),
        EntityType::AgentSession,
    );

    let found = service
        .search_tools(&access, &caller, execution, "send slack message")
        .await
        .unwrap();

    assert_eq!(
        found
            .matches
            .iter()
            .map(|found| found.tool.name.as_str())
            .collect::<Vec<_>>(),
        vec!["send_message", "list_channels"]
    );
    assert_eq!(found.matches[0].app.key, "slack");
    assert_eq!(
        found
            .unsearched
            .iter()
            .map(|app| app.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Internal wiki"]
    );
}

/// Answers every ask with the next of its answers and records what each
/// card would show. Its session is owned by owner@example.com.
struct Deletes {
    answers: Mutex<Vec<ProgramDeleteAnswer>>,
    asked: Mutex<Vec<serde_json::Value>>,
    /// What each Ask first card about a program's changes would show.
    changes: Mutex<Vec<serde_json::Value>>,
}

#[async_trait]
impl ConnectedAppTools for Deletes {
    async fn accounts(&self, _: AgentSessionId) -> Result<SessionAccounts, CodeModeError> {
        Ok(SessionAccounts {
            owner: MacroUserIdStr::parse_from_str("macro|owner@example.com")
                .unwrap()
                .into_owned(),
            requester: None,
        })
    }
    async fn apps(&self, _: &ConnectedAppUse) -> Result<Vec<ConnectedApp>, CodeModeError> {
        unreachable!("these tests only delete")
    }
    async fn tools(
        &self,
        _: &ConnectedAppUse,
        _: &ConnectedAppRef,
    ) -> Result<Vec<ConnectedTool>, CodeModeError> {
        unreachable!("these tests only delete")
    }
    async fn call(
        &self,
        _: &ConnectedAppUse,
        _: &ConnectedAppRef,
        _: CallConnectedTool,
    ) -> Result<ConnectedToolResult, CodeModeError> {
        unreachable!("these tests only delete")
    }
    async fn discover(
        &self,
        _: &ConnectedAppUse,
        _: DiscoveryRequest,
    ) -> Result<DiscoverConnectorsResponse, CodeModeError> {
        unreachable!("these tests only delete")
    }
    async fn add_server(
        &self,
        _: &ConnectedAppUse,
        _: ConnectMcpServer,
    ) -> Result<ConnectMcpServerResponse, CodeModeError> {
        unreachable!("these tests only delete")
    }
    async fn ask_to_delete(
        &self,
        _: &ConnectedAppUse,
        _: &ProgramDelete,
        arguments: serde_json::Value,
    ) -> Result<ProgramDeleteAnswer, CodeModeError> {
        self.asked.lock().unwrap().push(arguments);
        Ok(self.answers.lock().unwrap().remove(0))
    }
    async fn ask_to_change(
        &self,
        _: &ConnectedAppUse,
        _: &ProgramDelete,
        arguments: serde_json::Value,
    ) -> Result<ProgramDeleteAnswer, CodeModeError> {
        self.changes.lock().unwrap().push(arguments);
        Ok(self.answers.lock().unwrap().remove(0))
    }
}

fn deleting_service(
    answers: Vec<ProgramDeleteAnswer>,
) -> (
    ConnectedAppService,
    Arc<Deletes>,
    EntityAccessReceipt<EditAccessLevel>,
    MacroUserIdStr<'static>,
    ExecutionId,
) {
    let session = AgentSessionId::new_from_uuid(macro_uuid::Uuid::from_u128(7));
    let execution = ExecutionId::mint();
    let caller = MacroUserIdStr::parse_from_str("macro|owner@example.com")
        .unwrap()
        .into_owned();
    let deletes = Arc::new(Deletes {
        answers: Mutex::new(answers),
        asked: Mutex::new(Vec::new()),
        changes: Mutex::new(Vec::new()),
    });
    let service = ConnectedAppService::new(
        Arc::new(Store(Mutex::new(Some(ExecutionRecord {
            execution_id: execution,
            acting_as: Some(ToolActor::Owner),
            turn_id: Some(macro_uuid::Uuid::from_u128(1)),
            source: "export async function main() {}".into(),
            status: ExecutionStatus::Running,
            result: None,
            error: None,
            calls: Vec::new(),
            activity: Vec::new(),
            activity_truncated: false,
            deadline: None,
        })))),
        Arc::new(Turns(Some(macro_uuid::Uuid::from_u128(1)))),
        deletes.clone(),
    );
    let access = EntityAccessReceipt::<EditAccessLevel>::dangerously_assert_authenticated_user(
        caller.clone(),
        &session.to_string(),
        EntityType::AgentSession,
    );
    (service, deletes, access, caller, execution)
}

fn trash_document() -> ProgramDelete {
    ProgramDelete {
        operation: "storage.deleteDocument".into(),
        method: "DELETE".into(),
        path: "/documents/doc-1".into(),
        body: None,
    }
}

#[tokio::test]
async fn a_programs_delete_asks_the_owner_and_runs_only_once_approved() {
    let waiting = ProgramDeleteAnswer::NotApproved {
        message: "Waiting for owner@example.com to approve DeleteFromProgram.".into(),
    };
    let (service, deletes, access, caller, execution) =
        deleting_service(vec![waiting.clone(), ProgramDeleteAnswer::Approved]);

    let first = service
        .ask_to_delete(&access, &caller, execution, trash_document())
        .await
        .unwrap();
    assert_eq!(first, waiting, "held until the owner answers the card");
    let rerun = service
        .ask_to_delete(&access, &caller, execution, trash_document())
        .await
        .unwrap();
    assert_eq!(rerun, ProgramDeleteAnswer::Approved, "runs once approved");

    let asked = deletes.asked.lock().unwrap();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0]["path"], "/documents/doc-1");
    assert!(asked[0]["action"].as_str().is_some(), "{}", asked[0]);
}

#[tokio::test]
async fn a_declined_delete_is_refused() {
    let declined = ProgramDeleteAnswer::NotApproved {
        message: "owner@example.com declined this call, so DeleteFromProgram did not run.".into(),
    };
    let (service, _, access, caller, execution) = deleting_service(vec![declined.clone()]);
    let answer = service
        .ask_to_delete(&access, &caller, execution, trash_document())
        .await
        .unwrap();
    assert_eq!(answer, declined);
}

#[tokio::test]
async fn a_read_or_a_non_deleting_query_never_asks() {
    let (service, deletes, access, caller, execution) = deleting_service(Vec::new());
    let read = ProgramDelete {
        operation: "storage.queryDatabases".into(),
        method: "POST".into(),
        path: "/databases/query".into(),
        body: Some(serde_json::json!({"sql": "SELECT * FROM leads"})),
    };
    assert_eq!(
        service
            .ask_to_delete(&access, &caller, execution, read)
            .await
            .unwrap(),
        ProgramDeleteAnswer::Approved
    );
    assert!(deletes.asked.lock().unwrap().is_empty(), "nothing asked");

    let deleting = ProgramDelete {
        operation: "storage.queryDatabases".into(),
        method: "POST".into(),
        path: "/databases/query".into(),
        body: Some(serde_json::json!({"sql": "DELETE FROM leads"})),
    };
    let (service, deletes, access, caller, execution) =
        deleting_service(vec![ProgramDeleteAnswer::Approved]);
    service
        .ask_to_delete(&access, &caller, execution, deleting)
        .await
        .unwrap();
    assert_eq!(deletes.asked.lock().unwrap()[0]["sql"], "DELETE FROM leads");
}

#[tokio::test]
async fn an_operation_the_catalog_does_not_know_is_refused() {
    let (service, deletes, access, caller, execution) = deleting_service(Vec::new());
    let forged = ProgramDelete {
        method: "GET".into(),
        ..trash_document()
    };
    assert!(matches!(
        service
            .ask_to_delete(&access, &caller, execution, forged)
            .await,
        Err(CodeModeError::Invalid(_))
    ));
    assert!(deletes.asked.lock().unwrap().is_empty());
}

fn create_routine() -> ProgramDelete {
    ProgramDelete {
        operation: "scheduled-action.createScheduledAction".into(),
        method: "POST".into(),
        path: "/scheduled-actions".into(),
        body: Some(serde_json::json!({"name": "Every 15 minutes"})),
    }
}

/// Ask first: a program's change asks the owner about the whole program,
/// once, and the program's changes go once the owner approves it.
#[tokio::test]
async fn a_programs_change_asks_about_the_whole_program_until_approved() {
    let waiting = ProgramDeleteAnswer::NotApproved {
        message: "Waiting for owner@example.com to approve ChangeFromProgram.".into(),
    };
    let (service, deletes, access, caller, execution) =
        deleting_service(vec![waiting.clone(), ProgramDeleteAnswer::ProgramApproved]);
    let first = service
        .ask_to_delete(&access, &caller, execution, create_routine())
        .await
        .unwrap();
    assert_eq!(first, waiting, "held until the owner answers the card");
    let update = ProgramDelete {
        operation: "scheduled-action.updateScheduledAction".into(),
        method: "PUT".into(),
        path: "/scheduled-actions/r-1".into(),
        body: Some(serde_json::json!({"enabled": false})),
    };
    let rerun = service
        .ask_to_delete(&access, &caller, execution, update)
        .await
        .unwrap();
    assert_eq!(rerun, ProgramDeleteAnswer::ProgramApproved);

    let changes = deletes.changes.lock().unwrap();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0]["program"], "export async function main() {}");
    assert!(changes[0]["first_change"].as_str().is_some(), "{}", changes[0]);
    assert!(deletes.asked.lock().unwrap().is_empty(), "no delete card");
}

/// SQL that creates or inserts is a change; SQL that reads is not.
#[tokio::test]
async fn a_query_that_creates_or_inserts_asks_first_and_a_read_does_not() {
    for sql in ["CREATE TABLE zq (id int)", "INSERT INTO zq VALUES (1), (2)"] {
        let (service, deletes, access, caller, execution) =
            deleting_service(vec![ProgramDeleteAnswer::ProgramApproved]);
        let query = ProgramDelete {
            operation: "storage.queryDatabases".into(),
            method: "POST".into(),
            path: "/databases/query".into(),
            body: Some(serde_json::json!({ "sql": sql })),
        };
        assert_eq!(
            service
                .ask_to_delete(&access, &caller, execution, query)
                .await
                .unwrap(),
            ProgramDeleteAnswer::ProgramApproved,
            "{sql}"
        );
        assert_eq!(deletes.changes.lock().unwrap().len(), 1, "{sql}");
    }
    let (service, deletes, access, caller, execution) = deleting_service(Vec::new());
    let read = ProgramDelete {
        operation: "storage.queryDatabases".into(),
        method: "POST".into(),
        path: "/databases/query".into(),
        body: Some(serde_json::json!({"sql": "SELECT * FROM zq"})),
    };
    assert_eq!(
        service
            .ask_to_delete(&access, &caller, execution, read)
            .await
            .unwrap(),
        ProgramDeleteAnswer::Approved
    );
    assert!(deletes.changes.lock().unwrap().is_empty());
}

/// Presenting a view is code mode's own machinery, not a change.
#[tokio::test]
async fn presenting_a_view_never_asks_first() {
    let (service, deletes, access, caller, execution) = deleting_service(Vec::new());
    let view = ProgramDelete {
        operation: "agent-harness.presentSessionView".into(),
        method: "POST".into(),
        path: "/agent-sessions/s-1/views".into(),
        body: Some(serde_json::json!({})),
    };
    assert_eq!(
        service
            .ask_to_delete(&access, &caller, execution, view)
            .await
            .unwrap(),
        ProgramDeleteAnswer::Approved
    );
    assert!(deletes.changes.lock().unwrap().is_empty());
}
