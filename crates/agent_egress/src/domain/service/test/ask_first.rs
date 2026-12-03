//! Ask first on the egress proxy: the owner's own turn (owner decision,
//! 2026-11-20).

use super::*;
use crate::domain::ports::OwnerAskFirst;
use serde_json::json;
use std::time::Duration;

/// Answers every owner the same, and counts how often it was read.
struct FixedAskFirst {
    answer: Result<bool, ()>,
    reads: Mutex<usize>,
}

impl FixedAskFirst {
    fn new(answer: Result<bool, ()>) -> Arc<Self> {
        Arc::new(Self {
            answer,
            reads: Mutex::new(0),
        })
    }
}

#[async_trait::async_trait]
impl OwnerAskFirst for FixedAskFirst {
    async fn asks_first(&self, _owner: &MacroUserIdStr<'static>) -> Result<bool, EgressError> {
        *self.reads.lock().unwrap() += 1;
        self.answer
            .map_err(|()| EgressError::Internal(rootcause::report!("settings unavailable")))
    }
}

fn macro_call(name: &str, arguments: &str) -> ProxyRequest {
    json_request(&format!(
        r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"{name}","arguments":{arguments}}}}}"#
    ))
}

fn macro_server() -> EgressTarget {
    EgressTarget::McpServer(McpDestination::Macro)
}

fn asking(
    prompter: Option<MacroUserIdStr<'static>>,
    settings: &Arc<FixedAskFirst>,
) -> EgressServiceImpl<
    StubSessions,
    SpyCredentials,
    SpyGithubTokens,
    SpyForwarder,
    RecordingApprovals,
> {
    gated(prompted_by(prompter), SpyCredentials::knowing())
        .with_ask_first(Arc::clone(settings) as Arc<dyn OwnerAskFirst>)
}

fn held_tools(
    service: &EgressServiceImpl<
        StubSessions,
        SpyCredentials,
        SpyGithubTokens,
        SpyForwarder,
        RecordingApprovals,
    >,
) -> Vec<String> {
    service
        .approvals
        .held
        .lock()
        .unwrap()
        .iter()
        .map(|(_, _, call, _)| call.name.clone())
        .collect()
}

/// On: a create in the owner's own turn opens their card and is not sent
/// until they answer.
#[tokio::test]
async fn ask_first_on_holds_a_create_in_the_owners_own_turn() {
    let settings = FixedAskFirst::new(Ok(true));
    let service = asking(Some(owner()), &settings);
    let response = service
        .proxy(
            &SessionToken::new("token"),
            macro_server(),
            macro_call("CreateDocument", r#"{"title":"Plan"}"#),
        )
        .await
        .expect("held");
    assert_eq!(response.status(), StatusCode::IM_USED, "the hold answered");
    assert!(!service.forward.was_called(), "nothing ran before approval");
    assert_eq!(held_tools(&service), ["CreateDocument"]);
}

/// On: a connected app's send asks too.
#[tokio::test]
async fn ask_first_on_holds_a_connected_app_send_in_the_owners_own_turn() {
    let settings = FixedAskFirst::new(Ok(true));
    let service = asking(Some(owner()), &settings);
    service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"send_message","arguments":{"to":"x"}}}"#,
            ),
        )
        .await
        .expect("held");
    assert!(!service.forward.was_called());
    assert_eq!(held_tools(&service), ["send_message"]);
}

/// Off: the same create runs at once, with no card.
#[tokio::test]
async fn ask_first_off_runs_a_create_in_the_owners_own_turn_without_a_card() {
    let settings = FixedAskFirst::new(Ok(false));
    let service = asking(Some(owner()), &settings);
    service
        .proxy(
            &SessionToken::new("token"),
            macro_server(),
            macro_call("CreateDocument", r#"{"title":"Plan"}"#),
        )
        .await
        .expect("proxied");
    assert!(service.forward.was_called());
    assert!(held_tools(&service).is_empty());
}

/// A delete asks whatever the choice.
#[tokio::test]
async fn a_delete_asks_with_ask_first_on_and_off() {
    for choice in [true, false] {
        let settings = FixedAskFirst::new(Ok(choice));
        let service = asking(Some(owner()), &settings);
        service
            .proxy(
                &SessionToken::new("token"),
                macro_server(),
                macro_call("MoveToTrash", r#"{"id":"d"}"#),
            )
            .await
            .expect("held");
        assert!(!service.forward.was_called(), "ask first {choice}");
        assert_eq!(held_tools(&service), ["MoveToTrash"], "ask first {choice}");
    }
}

/// Reads never ask, and never read the choice.
#[tokio::test]
async fn reads_never_ask_with_ask_first_on() {
    let settings = FixedAskFirst::new(Ok(true));
    let service = asking(Some(owner()), &settings);
    for (name, arguments) in [
        ("ReadContent", r#"{"id":"d"}"#),
        ("ListEntities", "{}"),
        ("QueryDatabase", r#"{"sql":"SELECT * FROM deals"}"#),
    ] {
        service
            .proxy(
                &SessionToken::new("token"),
                macro_server(),
                macro_call(name, arguments),
            )
            .await
            .expect("proxied");
    }
    assert!(held_tools(&service).is_empty());
    assert_eq!(*settings.reads.lock().unwrap(), 0, "a read never looks");
}

/// A choice that cannot be read asks.
#[tokio::test]
async fn an_unreadable_choice_asks() {
    let settings = FixedAskFirst::new(Err(()));
    let service = asking(Some(owner()), &settings);
    service
        .proxy(
            &SessionToken::new("token"),
            macro_server(),
            macro_call("CreateDocument", "{}"),
        )
        .await
        .expect("held");
    assert!(!service.forward.was_called());
    assert_eq!(held_tools(&service), ["CreateDocument"]);
}

/// A turn somebody else prompted keeps today's hold whatever the owner
/// chose: even with Ask first off, their call waits for the owner.
#[tokio::test]
async fn someone_elses_turn_is_held_as_before_with_ask_first_off() {
    let settings = FixedAskFirst::new(Ok(false));
    let service = asking(Some(asker()), &settings);
    service
        .proxy(
            &SessionToken::new("token"),
            macro_server(),
            macro_call("ReadContent", r#"{"id":"d"}"#),
        )
        .await
        .expect("held");
    assert!(!service.forward.was_called());
    assert_eq!(
        held_tools(&service),
        ["ReadContent"],
        "even a read waits, as before"
    );
    assert_eq!(
        *settings.reads.lock().unwrap(),
        0,
        "the owner's choice is not consulted"
    );
}

fn program_change() -> serde_json::Value {
    json!({"first_change": "Create Scheduled Action", "program": "export async function main() {}"})
}

/// On: a program's changes in the owner's own turn wait for one card about
/// the program, keyed by the exact program in this turn, and run once
/// approved.
#[tokio::test]
async fn ask_first_on_asks_about_a_programs_changes_until_approved() {
    let settings = FixedAskFirst::new(Ok(true));
    let service = asking(Some(owner()), &settings);
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    let ask = || {
        service.ask_program_change(
            &grant,
            "ChangeFromProgram",
            program_change(),
            Duration::from_secs(20),
        )
    };
    let waiting = ask().await.unwrap().expect("not approved yet");
    assert!(
        waiting.starts_with("Waiting for owner@macro.com to approve ChangeFromProgram"),
        "{waiting}"
    );
    *service.approvals.program_answer.lock().unwrap() =
        Some(crate::domain::approval::ProgramAsk::Approved);
    assert_eq!(ask().await.unwrap(), None, "the rerun's changes go");
    let expected = crate::domain::approval::program_call_key(
        grant.prompter.as_ref().unwrap().action_id,
        "macro",
        "ChangeFromProgram",
        &program_change(),
    );
    assert_eq!(
        service.approvals.program_keys.lock().unwrap().clone(),
        [expected.clone(), expected]
    );
}

/// Off: a program's changes go without a card.
#[tokio::test]
async fn ask_first_off_lets_a_programs_changes_go_without_a_card() {
    let settings = FixedAskFirst::new(Ok(false));
    let service = asking(Some(owner()), &settings);
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    let answer = service
        .ask_program_change(
            &grant,
            "ChangeFromProgram",
            program_change(),
            Duration::from_secs(20),
        )
        .await
        .unwrap();
    assert_eq!(answer, None);
    assert!(service.approvals.program_keys.lock().unwrap().is_empty());
}

/// A choice that cannot be read asks about a program's changes too.
#[tokio::test]
async fn an_unreadable_choice_asks_about_a_programs_changes() {
    let settings = FixedAskFirst::new(Err(()));
    let service = asking(Some(owner()), &settings);
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    let answer = service
        .ask_program_change(
            &grant,
            "ChangeFromProgram",
            program_change(),
            Duration::from_secs(20),
        )
        .await
        .unwrap();
    assert!(answer.is_some(), "waits for the card");
}

/// Somebody else's turn approved the program as a whole (`ExecuteCode` is
/// held there), so its changes are not asked about again.
#[tokio::test]
async fn somebody_elses_turn_does_not_ask_about_a_programs_changes_again() {
    let settings = FixedAskFirst::new(Ok(true));
    let service = asking(Some(asker()), &settings);
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    let answer = service
        .ask_program_change(
            &grant,
            "ChangeFromProgram",
            program_change(),
            Duration::from_secs(20),
        )
        .await
        .unwrap();
    assert_eq!(answer, None);
    assert_eq!(*settings.reads.lock().unwrap(), 0);
}

/// A delete is never asked about as a change.
#[tokio::test]
async fn a_delete_is_not_asked_about_as_a_change() {
    let settings = FixedAskFirst::new(Ok(true));
    let service = asking(Some(owner()), &settings);
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    assert!(
        service
            .ask_program_change(&grant, "DeleteFromProgram", json!({}), Duration::from_secs(20))
            .await
            .is_err()
    );
}
