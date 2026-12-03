//! The turn watchdog (`session/watchdog.rs`): a turn with no progress is
//! cancelled, ended with a plain timed-out reason, and its stuck transport
//! closed; a turn waiting on a person is left alone.

use super::*;
use crate::domain::session::{
    CloseReason, NoPersonWaits, PersonWaits, StopReason as SessionStopReason, TURN_TIMED_OUT,
    TurnWatchdog,
};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

const IDLE: Duration = Duration::from_secs(60);
const GRACE: Duration = Duration::from_secs(10);

/// Records why the session stopped.
#[derive(Default)]
struct StopObserver(Mutex<Vec<String>>);

impl crate::domain::ports::SessionTurnObserver for StopObserver {
    fn signal(&self, _: AgentSessionId, _: agent_fold::domain::model::TurnSignal) {}

    fn session_stopped(&self, _: AgentSessionId, reason: SessionStopReason) {
        self.0.lock().unwrap().push(reason.to_string());
    }

    fn runtime_closed(&self, _: AgentSessionId) {}
}

/// A lookup that never answers.
struct NeverAnswers;

impl PersonWaits for NeverAnswers {
    fn waiting_on_person(
        &self,
        _: AgentSessionId,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(std::future::pending())
    }
}

/// A person is always holding the turn up.
struct AlwaysWaiting;

impl PersonWaits for AlwaysWaiting {
    fn waiting_on_person(
        &self,
        _: AgentSessionId,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(std::future::ready(true))
    }
}

struct Running {
    repo: InMemoryAgentSessionRepo,
    session: AgentSessionId,
    inbound: mpsc::Sender<ToServerMessage>,
    outbound: mpsc::Receiver<ToRuntimeMessage>,
    observer: Arc<StopObserver>,
    task: tokio::task::JoinHandle<()>,
    prompt: AgentActionId,
}

/// A live session watched by `waits`, with one prompt sent and delivered.
async fn prompted(waits: Arc<dyn PersonWaits>) -> Running {
    prompted_with(Some(TurnWatchdog::new(IDLE, GRACE, waits)), None).await
}

/// A live session under `watchdog` and `runaway`, with one prompt delivered.
async fn prompted_with(
    watchdog: Option<TurnWatchdog>,
    runaway: Option<crate::domain::session::RunawayGuard>,
) -> Running {
    let repo = InMemoryAgentSessionRepo::new();
    let session = test_session();
    repo.insert_session(test_agent_session(session));
    let release = Arc::new(Notify::new());
    let logs = BlockingPromptLogs {
        repo: repo.clone(),
        entered: Arc::new(Notify::new()),
        release: release.clone(),
        hang_disconnect: false,
        fail_restore_log: None,
    };
    let (outbound_tx, mut outbound) = mpsc::channel(8);
    let (inbound, inbound_rx) = mpsc::channel(8);
    let (commands, command_rx) = mpsc::channel(8);
    let (handshake, _) = watch::channel(HandshakeStatus::Pending);
    let observer = Arc::new(StopObserver::default());
    let actor = SessionActor::new(
        session,
        None,
        "/workspace".to_owned(),
        Vec::new(),
        PermissionPolicy::AutoAccept,
        RecordingTransport {
            outbound: outbound_tx,
            inbound: inbound_rx,
        },
        logs,
        command_rx,
        handshake,
        Arc::new(NoOpTurnObserver),
        Arc::new(crate::domain::ports::NoOpToolCatalog),
    )
    .with_turn_watchdog(watchdog)
    .with_runaway_guard(runaway);
    let active = Arc::new(ActiveSessions::new());
    let (stopped_tx, _) = watch::channel(false);
    let claim = claim_for_test(&repo, session).await;
    let task = tokio::spawn(run_session(
        actor,
        Arc::downgrade(&active),
        Arc::new(()),
        stopped_tx,
        CancellationToken::new(),
        repo.clone(),
        claim,
        observer.clone() as Arc<dyn crate::domain::ports::SessionTurnObserver>,
    ));
    open_test_session(&inbound, &mut outbound, session).await;

    release.notify_one();
    let prompt = AgentActionId::mint();
    let (completed, result) = oneshot::channel();
    commands
        .send(SessionMessage::Action(SessionCommand {
            user_id: None,
            action: AgentAction::prompt("summarize my week"),
            action_id: prompt,
            completed,
            span: tracing::Span::none(),
            enqueued_at: tokio::time::Instant::now(),
        }))
        .await
        .unwrap();
    let sent = outbound.recv().await.expect("the prompt is dispatched");
    assert_eq!(method(&sent).as_deref(), Some("session/prompt"));
    result.await.unwrap().expect("delivered");
    // Keep the command channel open for the life of the test.
    std::mem::forget(commands);
    Running {
        repo,
        session,
        inbound,
        outbound,
        observer,
        task,
        prompt,
    }
}

fn method(message: &ToRuntimeMessage) -> Option<String> {
    match message {
        ToRuntimeMessage::Acp(AcpMessage(agent_client_protocol::RawJsonRpcMessage::Request(
            request,
        ))) => Some(request.method.to_string()),
        ToRuntimeMessage::Acp(AcpMessage(
            agent_client_protocol::RawJsonRpcMessage::Notification(notification),
        )) => Some(notification.method.to_string()),
        _ => None,
    }
}

/// The error the log holds for the prompt, if the turn ended in one.
async fn logged_error(running: &Running) -> Option<String> {
    let request_id = running.prompt.to_request_id();
    running
        .repo
        .list_by_session(running.session)
        .await
        .unwrap()
        .into_iter()
        .find_map(|stored| match stored.entry.content {
            Message::ToServer(ToServerMessage::Acp(AcpMessage(
                agent_client_protocol::RawJsonRpcMessage::Response(
                    agent_client_protocol::schema::v1::Response::Error { id, error },
                ),
            ))) if id == request_id => Some(error.message),
            _ => None,
        })
}

/// A stream hung after its headers sends the session nothing: the turn is
/// cancelled after the idle limit, and a runtime that never answers the
/// cancel has its turn ended with the plain reason and its connection
/// closed, so the host attaches a fresh runtime for the next message.
#[tokio::test(start_paused = true)]
async fn a_turn_with_no_progress_is_cancelled_then_closed_when_stuck() {
    let mut running = prompted(Arc::new(NoPersonWaits)).await;

    let cancel = running.outbound.recv().await.expect("the cancel");
    assert_eq!(method(&cancel).as_deref(), Some("session/cancel"));

    // The runtime never answers. The actor stops on its own.
    (&mut running.task).await.unwrap();
    assert_eq!(
        logged_error(&running).await.as_deref(),
        Some(TURN_TIMED_OUT),
        "the turn ended with the plain reason"
    );
    assert_eq!(
        running.observer.0.lock().unwrap().as_slice(),
        [CloseReason::TurnTimedOut.to_string()]
    );
}

/// A runtime that answers the cancel in its grace keeps its connection, and
/// its answer is recorded as the timed-out reason, not a stop someone asked
/// for.
#[tokio::test(start_paused = true)]
async fn a_runtime_that_answers_the_cancel_keeps_its_connection() {
    let mut running = prompted(Arc::new(NoPersonWaits)).await;

    let cancel = running.outbound.recv().await.expect("the cancel");
    assert_eq!(method(&cancel).as_deref(), Some("session/cancel"));
    running
        .inbound
        .send(ToServerMessage::Acp(AcpMessage(
            agent_client_protocol::RawJsonRpcMessage::response(
                running.prompt.to_request_id(),
                Ok(serde_json::json!({ "stopReason": "cancelled" })),
            ),
        )))
        .await
        .unwrap();

    // Long past the grace, the actor still runs.
    tokio::time::sleep(GRACE * 3).await;
    assert!(!running.task.is_finished(), "the connection stays open");
    assert_eq!(
        logged_error(&running).await.as_deref(),
        Some(TURN_TIMED_OUT)
    );
    assert!(running.observer.0.lock().unwrap().is_empty());
    running.task.abort();
}

/// Progress pushes the limit out: a turn that keeps streaming is not
/// stopped, however long it runs in all.
#[tokio::test(start_paused = true)]
async fn progress_keeps_a_long_turn_alive() {
    let mut running = prompted(Arc::new(NoPersonWaits)).await;
    for _ in 0..5 {
        tokio::time::sleep(IDLE / 2).await;
        let chunk = agent_client_protocol::RawJsonRpcMessage::notification(
            "session/update".to_owned(),
            serde_json::json!({
                "sessionId": "acp-1",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "still working" }
                }
            }),
        )
        .unwrap();
        running
            .inbound
            .send(ToServerMessage::Acp(AcpMessage(chunk)))
            .await
            .unwrap();
    }
    assert!(running.outbound.try_recv().is_err(), "no cancel was sent");
    running.task.abort();
}

/// A turn waiting on a person (a call held for the owner's approval) is
/// never stopped for being quiet.
#[tokio::test(start_paused = true)]
async fn a_turn_waiting_on_a_person_is_not_stopped() {
    let mut running = prompted(Arc::new(AlwaysWaiting)).await;
    let waited = tokio::time::timeout(IDLE * 5, running.outbound.recv()).await;
    assert!(waited.is_err(), "nothing was sent: {waited:?}");
    assert!(!running.task.is_finished());
    running.task.abort();
}

/// A hold lookup that cannot answer counts as waiting: unknown never stops
/// a turn a person may be deciding on.
#[tokio::test(start_paused = true)]
async fn an_unanswered_hold_lookup_pauses_rather_than_stops() {
    let mut running = prompted(Arc::new(NeverAnswers)).await;
    let waited = tokio::time::timeout(IDLE * 5, running.outbound.recv()).await;
    assert!(waited.is_err(), "nothing was sent: {waited:?}");
    assert!(!running.task.is_finished());
    running.task.abort();
}

fn tool_call(id: &str, title: &str, input: serde_json::Value) -> ToServerMessage {
    ToServerMessage::Acp(AcpMessage(
        agent_client_protocol::RawJsonRpcMessage::notification(
            "session/update".to_owned(),
            serde_json::json!({
                "sessionId": "acp-1",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": id,
                    "title": title,
                    "status": "pending",
                    "rawInput": input,
                }
            }),
        )
        .unwrap(),
    ))
}

/// A call's final update: the runaway guard compares a call's arguments
/// once it has ended.
fn tool_done(id: &str) -> ToServerMessage {
    ToServerMessage::Acp(AcpMessage(
        agent_client_protocol::RawJsonRpcMessage::notification(
            "session/update".to_owned(),
            serde_json::json!({
                "sessionId": "acp-1",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": id,
                    "status": "completed",
                }
            }),
        )
        .unwrap(),
    ))
}

async fn answers_cancel_and_reads_runaway(mut running: Running) {
    let cancel = running.outbound.recv().await.expect("the cancel");
    assert_eq!(method(&cancel).as_deref(), Some("session/cancel"));
    running
        .inbound
        .send(ToServerMessage::Acp(AcpMessage(
            agent_client_protocol::RawJsonRpcMessage::response(
                running.prompt.to_request_id(),
                Ok(serde_json::json!({ "stopReason": "cancelled" })),
            ),
        )))
        .await
        .unwrap();
    tokio::time::sleep(GRACE * 3).await;
    assert_eq!(
        logged_error(&running).await.as_deref(),
        Some(crate::domain::session::TURN_RUNAWAY)
    );
    assert!(
        !running.task.is_finished(),
        "an answered stop keeps the connection"
    );
    running.task.abort();
}

/// A turn that starts more tool calls than the limit is stopped with the
/// plain runaway reason, on any engine (no idle watchdog here).
#[tokio::test(start_paused = true)]
async fn a_turn_past_its_tool_call_limit_is_stopped() {
    let running = prompted_with(
        None,
        Some(crate::domain::session::RunawayGuard::new(3, 100)),
    )
    .await;
    for call in 0..4 {
        running
            .inbound
            .send(tool_call(
                &format!("call-{call}"),
                "ReadCodeDocs",
                serde_json::json!({ "symbols": [call] }),
            ))
            .await
            .unwrap();
    }
    answers_cancel_and_reads_runaway(running).await;
}

/// The same call with the same arguments past the repeat limit stops the
/// turn, however few calls it made in all.
#[tokio::test(start_paused = true)]
async fn a_turn_repeating_one_call_is_stopped() {
    let running = prompted_with(
        None,
        Some(crate::domain::session::RunawayGuard::new(100, 2)),
    )
    .await;
    for call in 0..3 {
        let id = format!("call-{call}");
        running
            .inbound
            .send(tool_call(
                &id,
                "DescribeCodeTools",
                serde_json::json!({ "task": "list my contacts" }),
            ))
            .await
            .unwrap();
        running.inbound.send(tool_done(&id)).await.unwrap();
    }
    answers_cancel_and_reads_runaway(running).await;
}

/// Under the limits nothing is stopped.
#[tokio::test(start_paused = true)]
async fn a_turn_within_its_limits_runs_on() {
    let mut running =
        prompted_with(None, Some(crate::domain::session::RunawayGuard::new(5, 2))).await;
    for call in 0..5 {
        running
            .inbound
            .send(tool_call(
                &format!("call-{call}"),
                "ExecuteCode",
                serde_json::json!({ "source": call }),
            ))
            .await
            .unwrap();
    }
    tokio::time::sleep(GRACE).await;
    assert!(running.outbound.try_recv().is_err(), "no cancel was sent");
    running.task.abort();
}
