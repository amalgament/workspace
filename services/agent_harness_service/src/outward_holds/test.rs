use std::sync::Mutex;

use held_approvals::outbound::memory::MemoryHeldActions;
use serde_json::json;

use super::*;

fn owner() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email("owner@example.com").expect("user id")
}

#[derive(Default)]
struct Notices(Mutex<Vec<String>>);

#[async_trait]
impl HeldNotices for Notices {
    async fn notify(&self, held: &HeldAction, link: &str) {
        self.0
            .lock()
            .unwrap()
            .push(format!("{} {link}", held.summary));
    }
}

#[derive(Default)]
struct Runs(Mutex<Vec<Value>>);

#[async_trait]
impl HeldRunner for Runs {
    async fn run(&self, held: &HeldAction) -> Result<(), String> {
        self.0.lock().unwrap().push(held.arguments.clone());
        Ok(())
    }
}

struct Rig {
    store: Arc<MemoryHeldActions>,
    notices: Arc<Notices>,
    runs: Arc<Runs>,
    holds: Arc<HeldOutward<Arc<MemoryHeldActions>>>,
}

fn rig() -> Rig {
    let store = Arc::new(MemoryHeldActions::default());
    let notices = Arc::new(Notices::default());
    let runs = Arc::new(Runs::default());
    let holds = Arc::new(HeldOutward::new(
        Arc::clone(&store),
        Arc::clone(&notices) as Arc<dyn HeldNotices>,
        "https://app.example.com/",
    ));
    holds.with_runners(HashMap::from([(
        SEND_CONFIRMED_EMAIL.to_owned(),
        Arc::clone(&runs) as Arc<dyn HeldRunner>,
    )]));
    Rig {
        store,
        notices,
        runs,
        holds,
    }
}

fn email() -> Value {
    json!({"to": [{"email": "borrower@example.com"}], "subject": "Review", "body": "Thanks"})
}

async fn ask(rig: &Rig, tool: &str, arguments: &Value) -> OutwardAdmission {
    rig.holds
        .admit(OutwardAsk {
            user: &owner(),
            tool,
            arguments,
            summary: "Send an email".to_owned(),
            requester: "Your routine".to_owned(),
            session: None,
        })
        .await
}

/// A routine's email waits for its person, who is told once, and nothing
/// runs until they approve it.
#[tokio::test]
async fn a_held_send_waits_and_its_person_is_told_once() {
    let rig = rig();
    let first = ask(&rig, SEND_CONFIRMED_EMAIL, &email()).await;
    let OutwardAdmission::Waiting(text) = first else {
        panic!("waiting, got {first:?}");
    };
    assert!(text.starts_with("Waiting for your approval"), "{text}");
    let held = rig.store.all();
    assert_eq!(held.len(), 1);
    assert!(text.contains(&format!(
        "https://app.example.com/app/approvals/{}",
        held[0].id
    )));
    // The same call again only answers.
    assert!(matches!(
        ask(&rig, SEND_CONFIRMED_EMAIL, &email()).await,
        OutwardAdmission::Waiting(_)
    ));
    assert_eq!(rig.store.all().len(), 1);
    assert_eq!(rig.notices.0.lock().unwrap().len(), 1);
    assert!(rig.runs.0.lock().unwrap().is_empty());
}

/// Approving a held email sends it at once, exactly once: a later identical
/// call does not send it again but asks anew.
#[tokio::test]
async fn approving_a_held_send_runs_it_once() {
    let rig = rig();
    ask(&rig, SEND_CONFIRMED_EMAIL, &email()).await;
    let id = rig.store.all()[0].id;
    rig.holds.decide(id, &owner(), true).await.expect("decided");
    assert_eq!(*rig.runs.0.lock().unwrap(), vec![email()]);
    // Used: deciding again is refused, and a rerun holds a new one.
    assert!(matches!(
        rig.holds.decide(id, &owner(), true).await,
        Err(HeldError::NotPending)
    ));
    assert!(matches!(
        ask(&rig, SEND_CONFIRMED_EMAIL, &email()).await,
        OutwardAdmission::Waiting(_)
    ));
    assert_eq!(rig.runs.0.lock().unwrap().len(), 1);
}

/// Only the person it runs as decides it.
#[tokio::test]
async fn someone_else_cannot_decide_it() {
    let rig = rig();
    ask(&rig, SEND_CONFIRMED_EMAIL, &email()).await;
    let id = rig.store.all()[0].id;
    let other = MacroUserIdStr::try_from_email("other@example.com").expect("user id");
    assert!(matches!(
        rig.holds.decide(id, &other, true).await,
        Err(HeldError::NotFound)
    ));
    assert!(rig.runs.0.lock().unwrap().is_empty());
}

/// A call with no runner (a worker's write) goes out on the identical call
/// after approval, once.
#[tokio::test]
async fn a_rerun_after_approval_runs_once() {
    let rig = rig();
    let write = json!({"host": "api.example.com", "path": "/v1/customers", "fields": ["email"]});
    ask(&rig, CUSTOM_CONNECTION_WRITE, &write).await;
    let id = rig.store.all()[0].id;
    rig.holds.decide(id, &owner(), true).await.expect("decided");
    assert!(rig.runs.0.lock().unwrap().is_empty());
    assert_eq!(
        ask(&rig, CUSTOM_CONNECTION_WRITE, &write).await,
        OutwardAdmission::Run
    );
    assert!(matches!(
        ask(&rig, CUSTOM_CONNECTION_WRITE, &write).await,
        OutwardAdmission::Waiting(_)
    ));
    // A different call is never covered by the approval.
    let other = json!({"host": "api.example.com", "path": "/v1/customers", "fields": ["phone"]});
    assert!(matches!(
        ask(&rig, CUSTOM_CONNECTION_WRITE, &other).await,
        OutwardAdmission::Waiting(_)
    ));
}

/// Declined, nothing runs and the call is told so.
#[tokio::test]
async fn a_declined_send_never_runs() {
    let rig = rig();
    ask(&rig, SEND_CONFIRMED_EMAIL, &email()).await;
    let id = rig.store.all()[0].id;
    rig.holds
        .decide(id, &owner(), false)
        .await
        .expect("decided");
    assert!(matches!(
        ask(&rig, SEND_CONFIRMED_EMAIL, &email()).await,
        OutwardAdmission::Declined(_)
    ));
    assert!(rig.runs.0.lock().unwrap().is_empty());
}

/// Records each held native call it runs, with the session it ran in.
#[derive(Default)]
struct NativeRuns(Mutex<Vec<(String, Value, Value)>>);

#[async_trait]
impl HeldRunner for NativeRuns {
    async fn run(&self, held: &HeldAction) -> Result<(), String> {
        self.0.lock().unwrap().push((
            held.tool.clone(),
            held.arguments.clone(),
            held.binding.clone(),
        ));
        Ok(())
    }
}

/// A rig whose holds also run unattended sessions' native calls, and the
/// in-process gate's port over them.
fn native_rig() -> (Rig, Arc<NativeRuns>, UnattendedNativeHolds) {
    let rig = rig();
    let native = Arc::new(NativeRuns::default());
    rig.holds
        .with_native_runner(Arc::clone(&native) as Arc<dyn HeldRunner>);
    let port = UnattendedNativeHolds(Arc::clone(&rig.holds) as Arc<dyn OutwardHolds>);
    (rig, native, port)
}

fn session() -> agent_session::domain::model::AgentSessionId {
    agent_session::domain::model::AgentSessionId::new_from_uuid(uuid::Uuid::from_u128(0x5e55))
}

async fn hold_native(
    port: &UnattendedNativeHolds,
    tool: &str,
    arguments: &Value,
) -> agent_inmem::domain::tool_gate::UnattendedVerdict {
    use agent_inmem::domain::tool_gate::{UnattendedCall, UnattendedHolds as _};
    port.hold(UnattendedCall {
        session: session(),
        user: &owner(),
        tool,
        arguments,
    })
    .await
}

/// A delete held from a routine's run outlives the run: nothing runs until
/// its person approves it, then it runs once, in its session, even though
/// the turn that made it ended long before; approving again runs nothing.
#[tokio::test]
async fn an_unattended_call_runs_once_when_approved_after_its_turn() {
    use agent_inmem::domain::tool_gate::UnattendedVerdict;
    let (rig, native, port) = native_rig();
    let trash = json!({"entity_id": "doc-1"});
    let UnattendedVerdict::NotRun(text) = hold_native(&port, "MoveToTrash", &trash).await else {
        panic!("an unattended delete ran without approval");
    };
    assert!(text.contains("after this turn too"), "{text}");
    assert!(text.contains("https://app.example.com/app/approvals/"), "{text}");
    let held = rig.store.all();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].binding, json!({"agentSession": session().as_uuid().to_string()}));
    assert_eq!(rig.notices.0.lock().unwrap().len(), 1, "the person is told");
    assert!(native.0.lock().unwrap().is_empty());

    // The turn is long over; the person approves on the page.
    rig.holds
        .decide(held[0].id, &owner(), true)
        .await
        .expect("decided");
    assert_eq!(
        *native.0.lock().unwrap(),
        [(
            "MoveToTrash".to_owned(),
            trash.clone(),
            json!({"agentSession": session().as_uuid().to_string()})
        )]
    );

    // Approving twice runs it once.
    assert!(matches!(
        rig.holds.decide(held[0].id, &owner(), true).await,
        Err(HeldError::NotPending)
    ));
    assert_eq!(native.0.lock().unwrap().len(), 1);
    // The confirmed-email runner is never used for it.
    assert!(rig.runs.0.lock().unwrap().is_empty());
}

/// Declined, an unattended call never runs, and asking again is told so.
#[tokio::test]
async fn a_declined_unattended_call_never_runs() {
    use agent_inmem::domain::tool_gate::UnattendedVerdict;
    let (rig, native, port) = native_rig();
    let trash = json!({"entity_id": "doc-1"});
    hold_native(&port, "MoveToTrash", &trash).await;
    let id = rig.store.all()[0].id;
    rig.holds
        .decide(id, &owner(), false)
        .await
        .expect("decided");
    assert!(matches!(
        hold_native(&port, "MoveToTrash", &trash).await,
        UnattendedVerdict::NotRun(text) if text.starts_with("Nothing was sent: the person declined")
    ));
    assert!(native.0.lock().unwrap().is_empty());
}

/// A confirmed email held from an unattended session goes out through the
/// native runner on approval, once, so it runs in its session's scope;
/// never through the confirmed-email runner, which knows no session.
#[tokio::test]
async fn an_unattended_confirmed_email_runs_in_its_session() {
    let (rig, native, port) = native_rig();
    hold_native(&port, SEND_CONFIRMED_EMAIL, &email()).await;
    let id = rig.store.all()[0].id;
    rig.holds.decide(id, &owner(), true).await.expect("decided");
    assert_eq!(
        *native.0.lock().unwrap(),
        [(
            SEND_CONFIRMED_EMAIL.to_owned(),
            email(),
            json!({"agentSession": session().as_uuid().to_string()})
        )]
    );
    assert!(rig.runs.0.lock().unwrap().is_empty());
}

/// A held native call of `session` approved by `owner`.
fn held_from(session: Option<agent_session::domain::model::AgentSessionId>) -> HeldAction {
    let now = chrono::Utc::now();
    HeldAction {
        id: HeldActionId::generate(),
        user: owner(),
        tool: "MoveToTrash".to_owned(),
        arguments: json!({"entity_id": "doc-1"}),
        binding: session.map_or(Value::Null, native_binding),
        summary: "MoveToTrash".to_owned(),
        requester: Some("Your agent".to_owned()),
        fingerprint: String::new(),
        status: held_approvals::domain::model::HeldStatus::Approved,
        created_at: now,
        expires_at: now + chrono::Duration::hours(1),
        decided_at: Some(now),
        used_at: None,
    }
}

/// An approved call runs in its session's scope: as the session's owner,
/// attributed to the session's agent, metered as the session's feature and
/// recorded against the session.
#[tokio::test]
async fn an_approved_call_runs_as_its_sessions_agent_and_bills_its_owner() {
    let repo = agent_session::testing::InMemoryAgentSessionRepo::new();
    let row = agent_session::testing::test_agent_session(session());
    let agent = row.bot_id;
    repo.insert_session(row);
    let scope = RepoHeldSessions(repo)
        .scope(&held_from(Some(session())))
        .await
        .expect("in scope");
    assert_eq!(
        scope,
        HeldSessionScope {
            session: session(),
            owner: owner(),
            agent,
            agent_name: "Test Agent".to_owned(),
            feature: ai_usage::AiFeature::AgentSession,
        }
    );
}

/// A session that is gone, archived or owned by someone else runs nothing.
#[tokio::test]
async fn an_approved_call_of_a_gone_or_archived_session_runs_nothing() {
    let repo = agent_session::testing::InMemoryAgentSessionRepo::new();
    let sessions = RepoHeldSessions(repo.clone());
    assert_eq!(
        sessions.scope(&held_from(Some(session()))).await,
        Err(SESSION_GONE.to_owned())
    );
    assert_eq!(
        sessions.scope(&held_from(None)).await,
        Err(SESSION_GONE.to_owned())
    );

    let mut row = agent_session::testing::test_agent_session(session());
    row.archived = Some(agent_session::domain::model::SessionArchive {
        by: agent_session::domain::model::ArchiveCause::User,
        at: chrono::Utc::now(),
    });
    repo.insert_session(row);
    assert_eq!(
        sessions.scope(&held_from(Some(session()))).await,
        Err(SESSION_ARCHIVED.to_owned())
    );

    let mut row = agent_session::testing::test_agent_session(session());
    row.owner_id = model_owner::Owner::User(
        MacroUserIdStr::try_from_email("someone@example.com").expect("user id"),
    );
    repo.insert_session(row);
    assert_eq!(
        sessions.scope(&held_from(Some(session()))).await,
        Err(NOT_SESSION_OWNER.to_owned())
    );
}
