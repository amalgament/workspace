use std::sync::Mutex as StdMutex;

use super::*;

#[test]
fn reads_are_free_and_anything_unknown_is_a_write() {
    for read in [
        "ReadContent",
        "ListTags",
        "GetCompany",
        "SearchSkills",
        "FindPipelineEntries",
        "ListCrmReviews",
        "QueryDatabase",
        "WebSearch",
        "ListApps",
        "ListWorkers",
        "GetContact",
        "SearchContacts",
    ] {
        assert_eq!(classify(read), ActionClass::Read, "{read}");
    }
    // No prefix rule: a future tool named like a read is still a write.
    for write in [
        "CreateDocument",
        "EditDocument",
        "SendChannelMessage",
        // Answering a review item changes contacts.
        "ResolveCrmReview",
        "SomeToolAddedLater",
        "ExportPipelineCsv",
        "GetSomethingNew",
        "ReadAndDelete",
    ] {
        assert_eq!(classify(write), ActionClass::Write, "{write}");
    }
    assert_eq!(classify("UpdatePipelineEntries"), ActionClass::Bulk);
    // Imports are free only by exact name: a new Import tool is a write.
    // An import tool that deletes asks first, like every delete.
    for import in IMPORTS.iter().filter(|tool| !tool.starts_with("Delete")) {
        assert_eq!(classify(import), ActionClass::Import, "{import}");
    }
    assert_eq!(classify("ImportSomethingNew"), ActionClass::Write);
    for blocked in [
        "BashCodeExecution",
        "TextEditorCodeExecution",
        "ExecuteCode",
        "Subagent",
        "ConfigureAgent",
        "GenerateImage",
        "GenerateObject",
    ] {
        assert_eq!(classify(blocked), ActionClass::Blocked, "{blocked}");
    }
    // Starting and driving agent sessions is neither refused nor a write
    // (owner decision 2026-11-19).
    for session in [
        "DispatchCodingAgent",
        "CreateAgentSession",
        "ManageAgentSession",
    ] {
        assert_eq!(classify(session), ActionClass::AgentSession, "{session}");
    }
    assert_eq!(classify("ReadAgentSession"), ActionClass::Read);
    // The caller's own routines (owner decision 2026-11-19).
    for routine in ROUTINES {
        assert_eq!(classify(routine), ActionClass::Routine, "{routine}");
    }
    assert_eq!(
        classify("DeleteRoutine"),
        ActionClass::ConfirmInWorkspace
    );
    assert_eq!(classify("ListRoutines"), ActionClass::Read);
    assert_eq!(classify("ReadRoutine"), ActionClass::Read);
}

#[test]
fn a_bulk_call_is_one_unit_per_ten_records_at_least_one() {
    let records = |n: usize| serde_json::json!({ "entries": (0..n).map(|i| serde_json::json!({ "id": i })).collect::<Vec<_>>() });
    assert_eq!(units(ActionClass::Bulk, &records(0)).bulk_units, 1);
    assert_eq!(units(ActionClass::Bulk, &records(10)).bulk_units, 1);
    assert_eq!(units(ActionClass::Bulk, &records(11)).bulk_units, 2);
    assert_eq!(units(ActionClass::Write, &records(50)).writes, 1);
}

#[test]
fn the_rate_limit_holds_the_burst_and_the_day() {
    let limiter = RateLimiter::new(3, 5);
    let allowed = (0..10).filter(|_| limiter.allow("a")).count();
    assert_eq!(allowed, 3);
    assert!(limiter.allow("b"), "each person has their own limit");
    let daily = RateLimiter::new(1_000, 5);
    assert_eq!((0..10).filter(|_| daily.allow("a")).count(), 5);
}

struct Gate {
    answer: Result<AgentActionAdmission, ()>,
    asked: StdMutex<Vec<AgentActionUnits>>,
    finished: StdMutex<Vec<(Uuid, bool)>>,
}

impl Gate {
    fn new(answer: Result<AgentActionAdmission, ()>) -> Arc<Self> {
        Arc::new(Self {
            answer,
            asked: StdMutex::new(Vec::new()),
            finished: StdMutex::new(Vec::new()),
        })
    }
}

impl ActionGate for Gate {
    fn admit<'a>(
        &'a self,
        _user: &'a str,
        _tool: &'a str,
        units: AgentActionUnits,
    ) -> BoxFuture<'a, Result<AgentActionAdmission, ()>> {
        self.asked.lock().unwrap().push(units);
        let answer = self.answer;
        Box::pin(async move { answer })
    }
    fn finish<'a>(&'a self, _user: &'a str, action: Uuid, succeeded: bool) -> BoxFuture<'a, ()> {
        self.finished.lock().unwrap().push((action, succeeded));
        Box::pin(async {})
    }
}

fn refused(admitted: Admitted) -> Option<&'static str> {
    match admitted {
        Admitted::Refuse(text) => Some(text),
        Admitted::Run { .. } => None,
    }
}

const ARGS: serde_json::Value = serde_json::Value::Null;

#[tokio::test]
async fn off_runs_everything_unmetered() {
    let actions = AgentActions::off();
    assert!(refused(actions.admit("u", "BashCodeExecution", &ARGS).await).is_none());
    // Except a delete that must ask first: that is not a billing rule.
    assert_eq!(
        refused(actions.admit("u", "DeleteRoutine", &ARGS).await),
        Some(CONFIRM_DELETE_IN_WORKSPACE)
    );
}

#[tokio::test]
async fn reads_never_reach_the_gate_and_code_runs_are_refused() {
    let gate = Gate::new(Err(()));
    let actions = AgentActions::new(Some(gate.clone() as Arc<dyn ActionGate>), None);
    assert!(refused(actions.admit("u", "ReadContent", &ARGS).await).is_none());
    assert_eq!(
        refused(actions.admit("u", "ExecuteCode", &ARGS).await),
        Some(BLOCKED_TEXT)
    );
    assert!(gate.asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn refusals_carry_the_text_the_agent_shows_the_person() {
    for (answer, text) in [
        (
            Ok(AgentActionAdmission::Denied(PlatformCreditDenial::NoCredit)),
            NO_CREDIT,
        ),
        (
            Ok(AgentActionAdmission::Denied(
                PlatformCreditDenial::LimitReached,
            )),
            LIMIT_REACHED,
        ),
        (
            Ok(AgentActionAdmission::Denied(
                PlatformCreditDenial::NotMember,
            )),
            NOT_MEMBER,
        ),
        (Err(()), PAUSED),
    ] {
        let actions = AgentActions::new(Some(Gate::new(answer) as Arc<dyn ActionGate>), None);
        assert_eq!(
            refused(actions.admit("u", "CreateDocument", &ARGS).await),
            Some(text)
        );
    }
    assert!(NO_CREDIT.contains("account.amalgament.com/billing"));
}

#[tokio::test]
async fn an_admitted_write_runs_and_is_finished_with_its_outcome() {
    let action = Uuid::from_u128(7);
    let gate = Gate::new(Ok(AgentActionAdmission::Allowed {
        action: Some(action),
    }));
    let actions = AgentActions::new(Some(gate.clone() as Arc<dyn ActionGate>), None);
    let Admitted::Run { action: admitted } = actions.admit("u", "CreateDocument", &ARGS).await
    else {
        panic!("refused");
    };
    assert_eq!(gate.asked.lock().unwrap()[0].writes, 1);
    actions.finish("u", admitted, false).await;
    actions.finish("u", admitted, true).await;
    assert_eq!(
        gate.finished.lock().unwrap().as_slice(),
        [(action, false), (action, true)]
    );
}

#[tokio::test]
async fn the_rate_limit_applies_before_anything_else() {
    let gate = Gate::new(Ok(AgentActionAdmission::Allowed { action: None }));
    let actions = AgentActions::new(
        Some(gate.clone() as Arc<dyn ActionGate>),
        Some(RateLimiter::new(1, 100)),
    );
    assert!(refused(actions.admit("u", "ReadContent", &ARGS).await).is_none());
    assert_eq!(
        refused(actions.admit("u", "ReadContent", &ARGS).await),
        Some(RATE_LIMITED)
    );
}

/// The AI credit check, answering `answer` and recording who it was asked for.
struct Credit {
    answer: Result<(), ai_billing::AiAdmissionError>,
    asked: StdMutex<Vec<(String, ai_billing::AiFeature)>>,
}

impl Credit {
    fn new(answer: Result<(), ai_billing::AiAdmissionError>) -> Arc<Self> {
        Arc::new(Self {
            answer,
            asked: StdMutex::new(Vec::new()),
        })
    }
}

impl AiAdmissionService for Credit {
    fn admit<'a>(
        &'a self,
        user: &'a MacroUserIdStr<'_>,
        feature: ai_billing::AiFeature,
    ) -> ai_billing::AdmissionFuture<'a> {
        self.asked.lock().unwrap().push((user.to_string(), feature));
        let answer = self.answer;
        Box::pin(async move { answer })
    }
}

const CALLER: &str = "macro|caller@example.com";
const SESSION_TOOLS: [&str; 3] = [
    "DispatchCodingAgent",
    "CreateAgentSession",
    "ManageAgentSession",
];

/// Owner decision 2026-11-19: a connected agent may start and drive the
/// sandboxed coder without a write charge, since its sandbox time and model
/// calls are billed to the caller on their own. Only the caller's AI credit
/// is checked, and every other code run stays refused.
#[tokio::test]
async fn a_connected_agent_starts_the_coder_without_a_write_charge() {
    // A gate that would refuse every write: the coder never reaches it.
    let gate = Gate::new(Ok(AgentActionAdmission::Denied(
        PlatformCreditDenial::NoCredit,
    )));
    let credit = Credit::new(Ok(()));
    let actions = AgentActions::new(Some(gate.clone() as Arc<dyn ActionGate>), None)
        .with_session_credit(credit.clone() as Arc<dyn AiAdmissionService>);
    for tool in SESSION_TOOLS {
        let Admitted::Run { action } = actions.admit(CALLER, tool, &ARGS).await else {
            panic!("{tool} refused");
        };
        assert_eq!(action, None, "{tool} records no charge");
        assert_eq!(units(classify(tool), &ARGS), AgentActionUnits::default());
    }
    assert!(gate.asked.lock().unwrap().is_empty(), "no write unit asked");
    assert_eq!(
        *credit.asked.lock().unwrap(),
        vec![(CALLER.to_owned(), ai_billing::AiFeature::AgentSession); 3]
    );
    for blocked in [
        "ExecuteCode",
        "BashCodeExecution",
        "Subagent",
        "ConfigureAgent",
        "GenerateObject",
    ] {
        assert_eq!(
            refused(actions.admit(CALLER, blocked, &ARGS).await),
            Some(BLOCKED_TEXT),
            "{blocked}"
        );
    }
    assert!(gate.asked.lock().unwrap().is_empty());
    assert_eq!(credit.asked.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn a_caller_out_of_credit_cannot_start_the_coder() {
    for (reason, text) in [
        (ai_billing::DenyReason::AllowanceExhausted, NO_CREDIT),
        (ai_billing::DenyReason::OverageLimitReached, NO_CREDIT),
        (ai_billing::DenyReason::SessionEnded, NOT_MEMBER),
        (ai_billing::DenyReason::SupportNoBudget, SUPPORT_NO_BUDGET),
    ] {
        let gate = Gate::new(Ok(AgentActionAdmission::Allowed { action: None }));
        let actions = AgentActions::new(Some(gate.clone() as Arc<dyn ActionGate>), None)
            .with_session_credit(
                Credit::new(Err(ai_billing::AiAdmissionError::Denied(reason)))
                    as Arc<dyn AiAdmissionService>,
            );
        for tool in SESSION_TOOLS {
            assert_eq!(
                refused(actions.admit(CALLER, tool, &ARGS).await),
                Some(text),
                "{tool} {reason}"
            );
        }
        assert!(gate.asked.lock().unwrap().is_empty());
    }
    let unavailable = AgentActions::new(
        Some(Gate::new(Ok(AgentActionAdmission::Allowed { action: None })) as Arc<dyn ActionGate>),
        None,
    )
    .with_session_credit(
        Credit::new(Err(ai_billing::AiAdmissionError::Unavailable)) as Arc<dyn AiAdmissionService>
    );
    assert_eq!(
        refused(
            unavailable
                .admit(CALLER, "DispatchCodingAgent", &ARGS)
                .await
        ),
        Some(PAUSED)
    );
}

/// Stopping, renaming, archiving or deleting a session never runs the agent,
/// so it works with no credit; prompting does, and is refused. Anything that
/// does not read as a known action is checked (fails closed).
#[tokio::test]
async fn out_of_credit_a_caller_can_still_stop_and_delete_but_not_prompt() {
    let gate = Gate::new(Err(()));
    let credit = Credit::new(Err(ai_billing::AiAdmissionError::Denied(
        ai_billing::DenyReason::AllowanceExhausted,
    )));
    let actions = AgentActions::new(Some(gate.clone() as Arc<dyn ActionGate>), None)
        .with_session_credit(credit.clone() as Arc<dyn AiAdmissionService>);
    let manage = |action: serde_json::Value| {
        serde_json::json!({
            "sessionId": "0190b6d2-0000-7000-8000-000000000001",
            "action": action,
        })
    };
    for action in [
        serde_json::json!({"type": "stop"}),
        serde_json::json!({"type": "delete"}),
        serde_json::json!({"type": "rename", "name": "New name"}),
        serde_json::json!({"type": "archive", "archived": true}),
        serde_json::json!({"type": "archive", "archived": false}),
    ] {
        assert!(
            refused(
                actions
                    .admit(CALLER, "ManageAgentSession", &manage(action.clone()))
                    .await
            )
            .is_none(),
            "{action}"
        );
    }
    assert!(credit.asked.lock().unwrap().is_empty());
    for running in [
        manage(serde_json::json!({"type": "prompt", "prompt": "Continue."})),
        manage(serde_json::json!({"type": "resume"})),
        serde_json::json!({"sessionId": "0190b6d2-0000-7000-8000-000000000001"}),
        ARGS,
    ] {
        assert_eq!(
            refused(actions.admit(CALLER, "ManageAgentSession", &running).await),
            Some(NO_CREDIT),
            "{running}"
        );
    }
    // Starting a session always runs the agent, whatever its arguments say.
    for tool in ["DispatchCodingAgent", "CreateAgentSession"] {
        assert_eq!(
            refused(
                actions
                    .admit(CALLER, tool, &manage(serde_json::json!({"type": "stop"})))
                    .await
            ),
            Some(NO_CREDIT),
            "{tool}"
        );
    }
    assert!(gate.asked.lock().unwrap().is_empty(), "no write unit asked");
}

#[tokio::test]
async fn the_rate_limit_holds_for_starting_the_coder() {
    let credit = Credit::new(Ok(()));
    let actions = AgentActions::new(
        Some(Gate::new(Err(())) as Arc<dyn ActionGate>),
        Some(RateLimiter::new(1, 100)),
    )
    .with_session_credit(credit.clone() as Arc<dyn AiAdmissionService>);
    assert!(refused(actions.admit(CALLER, "DispatchCodingAgent", &ARGS).await).is_none());
    assert_eq!(
        refused(actions.admit(CALLER, "DispatchCodingAgent", &ARGS).await),
        Some(RATE_LIMITED)
    );
    assert_eq!(credit.asked.lock().unwrap().len(), 1);
}

#[test]
fn every_tool_the_import_toolsets_register_is_free() {
    use ai_tools::ToolImportService;
    use import::inbound::toolset::{import_toolset, notion_import_toolset};
    let names: Vec<String> = import_toolset::<ToolImportService>()
        .tools
        .into_keys()
        .chain(
            notion_import_toolset::<ToolImportService>()
                .tools
                .into_keys(),
        )
        .collect();
    assert!(names.len() >= 8, "{names:?}");
    for name in names {
        let class = classify(&name);
        assert!(
            matches!(
                class,
                ActionClass::Import | ActionClass::Read | ActionClass::ConfirmInWorkspace
            ),
            "{name} is {class:?}"
        );
    }
}

#[tokio::test]
async fn imports_are_free_however_large_and_never_reach_the_gate() {
    // Owner decision 2026-11-10: imports are free however they happen.
    let gate = Gate::new(Err(()));
    let actions = AgentActions::new(Some(gate.clone() as Arc<dyn ActionGate>), None);
    let mut rows = String::from("name,domain\n");
    for i in 0..100_000 {
        rows.push_str(&format!("Company {i},c{i}.example\n"));
    }
    let large = serde_json::json!({ "csv": rows });
    for import in IMPORTS.iter().filter(|tool| !tool.starts_with("Delete")) {
        assert!(
            refused(actions.admit("u", import, &large).await).is_none(),
            "{import}"
        );
        assert_eq!(
            units(ActionClass::Import, &large),
            AgentActionUnits::default()
        );
    }
    assert!(gate.asked.lock().unwrap().is_empty());
    // A tool named like an import but not listed is charged as a write.
    assert_eq!(
        refused(actions.admit("u", "ImportSomethingNew", &ARGS).await),
        Some(PAUSED)
    );
    assert_eq!(gate.asked.lock().unwrap()[0].writes, 1);
}

#[tokio::test]
async fn every_blocked_tool_is_refused_before_it_runs_and_never_reaches_the_gate() {
    let gate = Gate::new(Ok(AgentActionAdmission::Allowed { action: None }));
    let actions = AgentActions::new(Some(gate.clone() as Arc<dyn ActionGate>), None);
    for tool in BLOCKED {
        assert_eq!(
            refused(actions.admit("u", tool, &ARGS).await),
            Some(BLOCKED_TEXT),
            "{tool}"
        );
    }
    assert!(gate.asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_call_another_meter_charges_is_only_rate_limited() {
    let gate = Gate::new(Err(()));
    let actions = AgentActions::new(
        Some(gate.clone() as Arc<dyn ActionGate>),
        Some(RateLimiter::new(1, 100)),
    );
    assert!(refused(actions.admit_rate_limited("u")).is_none());
    assert_eq!(refused(actions.admit_rate_limited("u")), Some(RATE_LIMITED));
    assert!(gate.asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn managing_connections_never_costs_credits() {
    // Listing and starting a connection read or record a link only;
    // disconnecting takes access away, which must never be charged. None
    // of them reaches the gate, even one that would refuse every write.
    assert_eq!(classify("ListConnections"), ActionClass::Read);
    assert_eq!(classify("StartConnection"), ActionClass::Read);
    // Disconnecting deletes the grant, so it asks first like every delete.
    assert_eq!(
        classify("DisconnectConnection"),
        ActionClass::ConfirmInWorkspace
    );
    let gate = Gate::new(Err(()));
    let actions = AgentActions::new(Some(gate.clone() as Arc<dyn ActionGate>), None);
    let args = serde_json::json!({"app": "hubspot", "confirmation_code": "x"});
    for tool in ["ListConnections", "StartConnection"] {
        assert!(
            refused(actions.admit("u", tool, &args).await).is_none(),
            "{tool}"
        );
    }
    assert_eq!(
        refused(actions.admit("u", "DisconnectConnection", &args).await),
        Some(CONFIRM_DELETE_IN_WORKSPACE)
    );
    assert_eq!(
        units(ActionClass::Connection, &args),
        AgentActionUnits::default()
    );
    assert!(gate.asked.lock().unwrap().is_empty());
}

/// Owner decision 2026-11-19: a connected agent creates, changes and runs
/// its person's own routines with no write charge, since each run is billed
/// to the owner as Automation work when it runs. Creating and running check
/// the caller's Automation credit; changing (pausing) never does.
#[tokio::test]
async fn a_connected_agent_creates_and_runs_a_routine_without_a_write_charge() {
    let gate = Gate::new(Ok(AgentActionAdmission::Denied(
        PlatformCreditDenial::NoCredit,
    )));
    let credit = Credit::new(Ok(()));
    let actions = AgentActions::new(Some(gate.clone() as Arc<dyn ActionGate>), None)
        .with_session_credit(credit.clone() as Arc<dyn AiAdmissionService>);
    for tool in ROUTINES {
        let Admitted::Run { action } = actions.admit(CALLER, tool, &ARGS).await else {
            panic!("{tool} refused");
        };
        assert_eq!(action, None, "{tool} records no charge");
        assert_eq!(units(classify(tool), &ARGS), AgentActionUnits::default());
    }
    assert!(gate.asked.lock().unwrap().is_empty(), "no write unit asked");
    assert_eq!(
        *credit.asked.lock().unwrap(),
        vec![(CALLER.to_owned(), ai_billing::AiFeature::Automation); 2],
        "create and run are checked as the caller's Automation work"
    );
    for blocked in ["ExecuteCode", "BashCodeExecution", "Subagent", "ConfigureAgent"] {
        assert_eq!(
            refused(actions.admit(CALLER, blocked, &ARGS).await),
            Some(BLOCKED_TEXT),
            "{blocked}"
        );
    }
}

#[tokio::test]
async fn a_caller_out_of_credit_cannot_create_or_run_a_routine_but_can_pause_one() {
    for (reason, text) in [
        (ai_billing::DenyReason::AllowanceExhausted, NO_CREDIT),
        (ai_billing::DenyReason::FreeAllowanceExhausted, NO_CREDIT),
        (ai_billing::DenyReason::OverageLimitReached, NO_CREDIT),
        (ai_billing::DenyReason::SessionEnded, NOT_MEMBER),
        // A support seat gets the app's own refusal.
        (
            ai_billing::DenyReason::SupportNoBudget,
            SUPPORT_SEAT_ROUTINE_REFUSAL,
        ),
    ] {
        let gate = Gate::new(Ok(AgentActionAdmission::Allowed { action: None }));
        let credit = Credit::new(Err(ai_billing::AiAdmissionError::Denied(reason)));
        let actions = AgentActions::new(Some(gate.clone() as Arc<dyn ActionGate>), None)
            .with_session_credit(credit.clone() as Arc<dyn AiAdmissionService>);
        for tool in ["CreateRoutine", "RunRoutine"] {
            assert_eq!(
                refused(actions.admit(CALLER, tool, &ARGS).await),
                Some(text),
                "{tool} {reason}"
            );
        }
        let pause = serde_json::json!({
            "routineId": "0190b6d2-0000-7000-8000-000000000001",
            "change": {"type": "enabled", "enabled": false},
        });
        assert!(
            refused(actions.admit(CALLER, "UpdateRoutine", &pause).await).is_none(),
            "pausing works with no credit ({reason})"
        );
        assert_eq!(credit.asked.lock().unwrap().len(), 2);
        assert!(gate.asked.lock().unwrap().is_empty());
    }
    let unavailable = AgentActions::new(
        Some(Gate::new(Ok(AgentActionAdmission::Allowed { action: None })) as Arc<dyn ActionGate>),
        None,
    )
    .with_session_credit(
        Credit::new(Err(ai_billing::AiAdmissionError::Unavailable)) as Arc<dyn AiAdmissionService>
    );
    assert_eq!(
        refused(unavailable.admit(CALLER, "RunRoutine", &ARGS).await),
        Some(PAUSED)
    );
}

#[tokio::test]
async fn the_rate_limit_holds_for_routines() {
    let credit = Credit::new(Ok(()));
    let actions = AgentActions::new(
        Some(Gate::new(Err(())) as Arc<dyn ActionGate>),
        Some(RateLimiter::new(1, 100)),
    )
    .with_session_credit(credit.clone() as Arc<dyn AiAdmissionService>);
    assert!(refused(actions.admit(CALLER, "RunRoutine", &ARGS).await).is_none());
    for tool in ["RunRoutine", "CreateRoutine", "UpdateRoutine", "DeleteRoutine"] {
        assert_eq!(
            refused(actions.admit(CALLER, tool, &ARGS).await),
            Some(RATE_LIMITED),
            "{tool}"
        );
    }
    assert_eq!(credit.asked.lock().unwrap().len(), 1);
}

/// Deletes always ask first (owner decision 2026-11-19); over MCP there is
/// no card, so deleting a routine is sent to the workspace, never run and
/// never charged, whatever the caller's credit.
#[tokio::test]
async fn deleting_a_routine_is_sent_to_the_workspace_to_confirm() {
    let gate = Gate::new(Ok(AgentActionAdmission::Allowed { action: None }));
    let credit = Credit::new(Ok(()));
    let actions = AgentActions::new(Some(gate.clone() as Arc<dyn ActionGate>), None)
        .with_session_credit(credit.clone() as Arc<dyn AiAdmissionService>);
    let args = serde_json::json!({"routineId": "0190b6d2-0000-7000-8000-000000000001"});
    assert_eq!(
        refused(actions.admit(CALLER, "DeleteRoutine", &args).await),
        Some(CONFIRM_DELETE_IN_WORKSPACE)
    );
    assert!(CONFIRM_DELETE_IN_WORKSPACE.contains("in the workspace"));
    assert!(gate.asked.lock().unwrap().is_empty());
    assert!(credit.asked.lock().unwrap().is_empty());
}

/// Every delete asks first (owner decision 2026-11-19), by the in-app
/// approval gate's own rule, metered or not: over MCP it is refused with the
/// confirm text, never charged and never run. A read-only query still runs.
#[tokio::test]
async fn every_delete_is_sent_to_the_workspace_to_confirm() {
    let gate = Gate::new(Ok(AgentActionAdmission::Allowed { action: None }));
    let credit = Credit::new(Ok(()));
    let metered = AgentActions::new(Some(gate.clone() as Arc<dyn ActionGate>), None)
        .with_session_credit(credit.clone() as Arc<dyn AiAdmissionService>);
    let off = AgentActions::off();
    let query = |sql: &str| serde_json::json!({"databaseId": "d", "sql": sql});
    let deleting = [
        ("MoveToTrash", ARGS),
        ("DropDraft", ARGS),
        ("DisconnectConnection", ARGS),
        ("RemoveFromPipeline", ARGS),
        ("RemoveMember", ARGS),
        ("DeleteCalendarEvent", ARGS),
        ("DeleteRoutine", ARGS),
        ("DeleteImportEntity", ARGS),
        ("QueryDatabase", query("DELETE FROM rows WHERE id = 1")),
        ("QueryDatabase", query("drop table rows")),
        ("QueryDatabase", query("TRUNCATE rows")),
    ];
    for actions in [&metered, &off] {
        for (tool, args) in &deleting {
            assert_eq!(
                refused(actions.admit(CALLER, tool, args).await),
                Some(CONFIRM_DELETE_IN_WORKSPACE),
                "{tool} {args}"
            );
        }
        assert!(
            refused(
                actions
                    .admit(CALLER, "QueryDatabase", &query("SELECT * FROM rows"))
                    .await
            )
            .is_none(),
            "a read-only query runs"
        );
    }
    assert!(gate.asked.lock().unwrap().is_empty(), "no delete is charged");
    assert!(credit.asked.lock().unwrap().is_empty());
}

/// A refused delete leaves nothing behind: later updates of the same rows
/// run, including rows whose own text says "delete" (test rows labelled for
/// deletion once had every later update refused, because the delete rule
/// read words inside the statement's quotes).
#[tokio::test]
async fn a_refused_delete_never_blocks_a_later_update_of_the_same_rows() {
    let gate = Gate::new(Ok(AgentActionAdmission::Allowed { action: None }));
    let metered = AgentActions::new(Some(gate.clone() as Arc<dyn ActionGate>), None);
    let off = AgentActions::off();
    let query = |sql: &str| serde_json::json!({"databaseId": "d", "sql": sql});
    for actions in [&metered, &off] {
        assert_eq!(
            refused(
                actions
                    .admit(
                        CALLER,
                        "QueryDatabase",
                        &query("DELETE FROM Leads WHERE Name = 'TEST delete me'"),
                    )
                    .await
            ),
            Some(CONFIRM_DELETE_IN_WORKSPACE)
        );
        for update in [
            "UPDATE Leads SET Stage = 'Won' WHERE Name = 'TEST delete me'",
            "UPDATE Leads SET Notes = 'x' WHERE Name = 'TEST delete me'",
            "UPDATE Leads SET \"Drop Reason\" = 'none' WHERE Name = 'Pat'",
        ] {
            assert!(
                refused(actions.admit(CALLER, "QueryDatabase", &query(update)).await).is_none(),
                "{update}"
            );
        }
    }
}

#[test]
fn a_final_refusal_says_not_to_retry_and_a_passing_one_does_not() {
    for text in [NOT_MEMBER, NO_CREDIT, BLOCKED_TEXT, CONFIRM_DELETE_IN_WORKSPACE] {
        let shown = shown_refusal(text);
        assert!(shown.starts_with(text), "{shown}");
        assert!(shown.ends_with(DO_NOT_RETRY), "{shown}");
    }
    for text in [RATE_LIMITED, PAUSED] {
        assert_eq!(shown_refusal(text), text);
    }
}

/// The workspace's own AI is charged as the in-process engine charges the
/// same call in chat, which is never as an agent action: a write, a bulk
/// write and an import from an in-app session never reach the gate, while
/// the same write from a connected agent is charged.
#[tokio::test]
async fn an_in_app_write_costs_what_it_costs_in_process() {
    let gate = Gate::new(Ok(AgentActionAdmission::Allowed {
        action: Some(Uuid::from_u128(9)),
    }));
    let actions = AgentActions::new(Some(gate.clone() as Arc<dyn ActionGate>), None);
    for tool in [
        "CreateDocument",
        "UpdatePipelineEntries",
        "ImportCompaniesCsv",
    ] {
        let Admitted::Run { action } = actions.admit_in_app("u", tool, &ARGS, false).await else {
            panic!("{tool} refused");
        };
        assert_eq!(action, None, "{tool} was charged");
    }
    assert!(gate.asked.lock().unwrap().is_empty(), "the gate was asked");
    // A connected agent's write is charged as before.
    let Admitted::Run { action } = actions.admit("u", "CreateDocument", &ARGS).await else {
        panic!("refused");
    };
    assert_eq!(action, Some(Uuid::from_u128(9)));
    // Code runs stay refused, in app too.
    assert_eq!(
        refused(actions.admit_in_app("u", "ExecuteCode", &ARGS, false).await),
        Some(BLOCKED_TEXT)
    );
}

/// An in-app delete runs on its approved egress card and on nothing else;
/// a connected agent's or an API key's delete keeps its own path.
#[tokio::test]
async fn an_in_app_delete_runs_only_on_its_approved_card() {
    for actions in [
        AgentActions::off(),
        AgentActions::new(Some(Gate::new(Err(())) as Arc<dyn ActionGate>), None),
    ] {
        assert!(
            refused(
                actions
                    .admit_in_app("u", "DeleteRoutine", &ARGS, true)
                    .await
            )
            .is_none()
        );
        assert_eq!(
            refused(
                actions
                    .admit_in_app("u", "DeleteRoutine", &ARGS, false)
                    .await
            ),
            Some(IN_APP_DELETE_NOT_APPROVED)
        );
        assert_eq!(
            refused(actions.admit("u", "DeleteRoutine", &ARGS).await),
            Some(CONFIRM_DELETE_IN_WORKSPACE)
        );
    }
}

/// The workspace's own AI keeps exactly the blocked tools the in-process
/// engine offers in chat; connected agents keep the whole block list.
#[test]
fn in_app_sessions_keep_exactly_the_in_process_chat_tools() {
    let chat = ai_tools::tools_for_all_capabilities(ai_tools::AiHost::AgentSession).toolset;
    for tool in BLOCKED {
        assert_eq!(
            IN_APP_UNBLOCKED.contains(tool),
            chat.tools.contains_key(*tool),
            "{tool}: in app must match the in-process chat"
        );
    }
    for tool in IN_APP_UNBLOCKED {
        assert!(BLOCKED.contains(tool), "{tool} is not blocked for connected agents");
    }
}

#[tokio::test]
async fn an_in_app_session_runs_the_chat_tools_a_connected_agent_cannot() {
    let gate = Gate::new(Ok(AgentActionAdmission::Allowed { action: None }));
    let actions = AgentActions::new(Some(gate.clone() as Arc<dyn ActionGate>), None);
    for tool in IN_APP_UNBLOCKED {
        let Admitted::Run { action } = actions.admit_in_app("u", tool, &ARGS, false).await else {
            panic!("{tool} refused in app");
        };
        assert_eq!(action, None, "{tool} was charged in app");
        assert_eq!(
            refused(actions.admit("u", tool, &ARGS).await),
            Some(BLOCKED_TEXT),
            "{tool}"
        );
    }
    assert!(gate.asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn sharing_a_server_is_a_charged_write_and_ending_a_share_is_free() {
    // Sharing hands out access to the owner's server: a write, admitted by
    // the gate like any other. Ending a share takes access away and never
    // costs credits, even with a gate that refuses every write.
    assert_eq!(classify("ShareMcpServer"), ActionClass::Write);
    assert_eq!(classify("UnshareMcpServer"), ActionClass::Connection);
    let args = serde_json::json!({"server": "Internal wiki"});
    assert_eq!(units(ActionClass::Write, &args).writes, 1);

    let refusing = Gate::new(Err(()));
    let actions = AgentActions::new(Some(refusing.clone() as Arc<dyn ActionGate>), None);
    assert!(refused(actions.admit("u", "UnshareMcpServer", &args).await).is_none());
    assert!(refusing.asked.lock().unwrap().is_empty());
    assert_eq!(
        refused(actions.admit("u", "ShareMcpServer", &args).await),
        Some(PAUSED)
    );
    assert_eq!(refusing.asked.lock().unwrap().len(), 1);
}
