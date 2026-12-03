//! A turn whose runtime dies or hangs never strands the messages queued
//! behind it: the queue dispatches onto a fresh runtime.

use super::*;
use agent_session::domain::session::{NoPersonWaits, TurnWatchdog};
use std::time::Duration;

/// An in-memory agent's session: managed, so a stop or a closed wire wakes
/// it through the container manager. `open_command`'s ad hoc bot is opened
/// as a sandbox, but its stored row (that bot, harness `opencode`) reads as
/// an external runtime's, which only its operator's dial can reconnect.
fn woken_open_command() -> OpenSession {
    let mut command = open_command();
    command.bot_id = bot_id::MACRO_NEW_BOT_ID;
    command.runtime.kind = AgentKind::InMemory;
    command
}

fn queued_prompt(text: &str) -> ControlEvent {
    ControlEvent {
        action: AgentAction::prompt(text),
        action_id: None,
        actor: Some(sender()),
        context: None,
        client: None,
    }
}

/// The runtime dies mid-turn with a message queued behind the turn. No
/// `TurnEnded` follows a death, so before this fix the message waited for
/// another prompt; now the stop itself wakes the sandbox and runs it.
#[tokio::test]
async fn a_runtime_death_mid_turn_runs_the_queued_message() {
    let ((service, _repo, containers, _announcer, _runtimes), _turns) =
        harness_with_signals(PromptContextMock::default(), PromptComposerMock::default());
    let id = AgentSessionId::new();
    let first =
        session_opened_with_a_running_turn(&service, &containers, id, woken_open_command()).await;
    service
        .control_event(id, queued_prompt("still wanted after the crash"))
        .await
        .expect("a mid-turn prompt queues");

    first.disconnects();

    let second = containers.wait_for_resumes(id, 1).await;
    complete_resume(&second).await;
    assert_eq!(
        prompts(&second.agent()),
        [vec![ContentBlock::from("still wanted after the crash")]]
    );
    assert!(
        service
            .queued_controls(id)
            .await
            .expect("queue lists")
            .is_empty()
    );
}

/// A turn hung after its model's headers sends nothing more. The person
/// presses Stop, the stuck runtime ignores the cancel, and a second message
/// waits behind the turn. The watchdog ends the turn, closes the stuck
/// runtime, and the queued message runs on a fresh one.
#[tokio::test]
async fn a_hung_turn_is_stopped_and_the_queued_message_runs() {
    let ((service, _repo, containers, _announcer, _runtimes), _turns) =
        harness_with_signals(PromptContextMock::default(), PromptComposerMock::default());
    containers.watch_turns(TurnWatchdog::new(
        Duration::from_millis(300),
        Duration::from_millis(100),
        Arc::new(NoPersonWaits),
    ));
    let id = AgentSessionId::new();
    let first =
        session_opened_with_a_running_turn(&service, &containers, id, woken_open_command()).await;
    service
        .control_event(id, queued_prompt("try the other report"))
        .await
        .expect("a mid-turn prompt queues");
    service
        .control_event(
            id,
            ControlEvent {
                action: AgentAction::Stop,
                action_id: None,
                actor: Some(sender()),
                context: None,
                client: None,
            },
        )
        .await
        .expect("a stop is accepted");

    // The runtime never answers the prompt or either cancel.
    let second = tokio::time::timeout(Duration::from_secs(20), containers.wait_for_resumes(id, 1))
        .await
        .expect("the stuck runtime was replaced");
    assert!(
        cancel_count(&first.agent()) >= 2,
        "the person's stop, then the watchdog's"
    );
    complete_resume(&second).await;
    assert_eq!(
        prompts(&second.agent()),
        [vec![ContentBlock::from("try the other report")]]
    );
}

/// A runner stopped for idleness closed its wire before the prompt was
/// written: nothing reached it, so the harness wakes it and sends the
/// prompt once, at once, instead of failing the first message after a wake.
#[tokio::test]
async fn a_prompt_to_a_closed_wire_wakes_the_runtime_and_sends_once() {
    let ((service, _repo, containers, _announcer, _runtimes), mut turns) =
        harness_with_signals(PromptContextMock::default(), PromptComposerMock::default());
    let id = AgentSessionId::new();
    let open = service.execute(id, HarnessCommand::Open(woken_open_command()));
    let drive = async {
        let spawned = containers.first_spawned().await;
        let container = containers
            .container(spawned)
            .expect("the spawned container is findable");
        complete_handshake(&container).await;
        container
    };
    let (opened, first) = tokio::join!(open, drive);
    opened.expect("open should succeed");
    turns.settled(id).await;
    first.closes_sends();

    let delivered = service.execute(
        id,
        HarnessCommand::Deliver(forward_message("after the idle stop")),
    );
    let wake = async {
        let second = containers.wait_for_resumes(id, 1).await;
        complete_resume(&second).await;
        second
    };
    let (delivered, second) = tokio::join!(delivered, wake);
    delivered.expect("the prompt goes through on the woken runtime");
    assert_eq!(containers.resumed(), 1);
    assert_eq!(
        prompts(&second.agent()),
        [vec![ContentBlock::from(context_prompt(
            "after the idle stop"
        ))]],
        "sent once, on the woken runtime"
    );
}
