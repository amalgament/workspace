use super::*;
use agent_inmem::domain::opencode::runner_config::RunnerModel;
use serde_json::json;

/// A runner's transport over two channels: what the bridge sends it, and
/// what it sends back.
struct FakeRunner {
    sent: mpsc::UnboundedSender<ToRuntimeMessage>,
    replies: mpsc::UnboundedReceiver<ToServerMessage>,
}

impl Transport<ToRuntimeMessage, ToServerMessage> for FakeRunner {
    type Sender = mpsc::UnboundedSender<ToRuntimeMessage>;
    type Receiver = mpsc::UnboundedReceiver<ToServerMessage>;

    fn split(self) -> (Self::Sender, Self::Receiver) {
        (self.sent, self.replies)
    }
}

struct Memory(&'static str);

impl OwnerMemory for Memory {
    fn memory<'a>(
        &'a self,
        _: &'a MacroUserIdStr<'static>,
    ) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async { Some(self.0.to_owned()) })
    }
}

/// Auto that picks Sonnet for every turn.
struct Sonnet;

impl AutoModelSelector for Sonnet {
    fn select<'a>(
        &'a self,
        _: &'a MacroUserIdStr<'static>,
        _: &'a str,
    ) -> Pin<Box<dyn Future<Output = &'static str> + Send + 'a>> {
        Box::pin(async { "anthropic/claude-sonnet-5-5" })
    }
}

fn owner() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email("owner@example.invalid").expect("a user id")
}

fn models() -> Arc<RunnerModels> {
    Arc::new(RunnerModels::new(
        [
            RunnerModel::new(
                "vercel/anthropic/claude-haiku-5.5",
                "Claude Haiku 5.5",
                None,
            ),
            RunnerModel::new(
                "vercel/anthropic/claude-sonnet-5.5",
                "Claude Sonnet 5.5",
                None,
            ),
        ]
        .into_iter()
        .flatten(),
    ))
}

fn acp_out(value: Value) -> ToRuntimeMessage {
    ToRuntimeMessage::Acp(AcpMessage(serde_json::from_value(value).expect("ACP")))
}

fn acp_in(value: Value) -> ToServerMessage {
    ToServerMessage::Acp(AcpMessage(serde_json::from_value(value).expect("ACP")))
}

fn value_of(message: ToRuntimeMessage) -> Value {
    let ToRuntimeMessage::Acp(AcpMessage(raw)) = message else {
        panic!("not ACP");
    };
    serde_json::to_value(raw).expect("JSON")
}

fn value_in(message: ToServerMessage) -> Value {
    let ToServerMessage::Acp(AcpMessage(raw)) = message else {
        panic!("not ACP");
    };
    serde_json::to_value(raw).expect("JSON")
}

/// An Auto prompt: the runner is switched to the turn's model first, the
/// prompt goes out only once the switch is accepted, it carries the owner's
/// memory, and the switch's answer never reaches the session.
#[tokio::test]
async fn an_auto_prompt_waits_for_the_switch_and_carries_memory() {
    let (to_runner, mut runner_sees) = mpsc::unbounded_channel();
    let (runner_says, replies) = mpsc::unbounded_channel();
    let bridge = OpencodeBridge::new(
        models(),
        BridgeSession {
            session_id: "s".to_owned(),
            model: "auto".to_owned(),
            identity: None,
            instructions: None,
        },
    );
    let transport = BridgeTransport::new(
        FakeRunner {
            sent: to_runner,
            replies,
        },
        bridge,
        owner(),
        Arc::new(Memory("Team: a mortgage broker.")),
        Arc::new(Sonnet),
    );
    let (sender, mut session_sees) = transport.split();

    // The runner opens on Haiku.
    runner_says
        .send(acp_in(json!({"jsonrpc": "2.0", "id": 1, "result": {"sessionId": "ses_1",
            "configOptions": [{"id": "model", "currentValue": "anthropic/anthropic--claude-haiku-5-5", "options": []}]}})))
        .expect("send");
    let opened = value_in(session_sees.recv().await.expect("the answer"));
    assert_eq!(
        opened["result"]["configOptions"][0]["currentValue"],
        json!("auto")
    );

    let prompt = tokio::spawn(async move {
        sender
            .send(acp_out(json!({"jsonrpc": "2.0", "id": 2, "method": "session/prompt",
                "params": {"sessionId": "ses_1", "prompt": [{"type": "text", "text": "Plan my quarter."}]}})))
            .await
    });

    let switch = value_of(runner_sees.recv().await.expect("the switch"));
    assert_eq!(switch["method"], json!("session/set_config_option"));
    assert_eq!(
        switch["params"]["value"],
        json!("anthropic/anthropic--claude-sonnet-5-5")
    );
    // Nothing else goes out until the switch is answered.
    assert!(runner_sees.try_recv().is_err());
    runner_says
        .send(acp_in(json!({"jsonrpc": "2.0", "id": switch["id"], "result": {"configOptions": [
            {"id": "model", "currentValue": "anthropic/anthropic--claude-sonnet-5-5", "options": []}]}})))
        .expect("send");

    let sent = value_of(runner_sees.recv().await.expect("the prompt"));
    assert_eq!(sent["method"], json!("session/prompt"));
    let context = sent["params"]["prompt"][0]["text"]
        .as_str()
        .expect("context");
    assert!(context.contains("<user_memory>\nTeam: a mortgage broker.\n</user_memory>"));
    assert_eq!(
        sent["params"]["prompt"][1]["text"],
        json!("Plan my quarter.")
    );
    prompt.await.expect("joined").expect("sent");

    // The switch's answer was the bridge's own.
    runner_says
        .send(acp_in(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "ses_1",
            "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Sure."}}}})))
        .expect("send");
    let next = value_in(session_sees.recv().await.expect("the update"));
    assert_eq!(next["method"], json!("session/update"));
}

/// A model the runner cannot run is refused to the session, and nothing
/// reaches the runner.
#[tokio::test]
async fn a_model_the_runner_cannot_run_is_answered_by_the_bridge() {
    let (to_runner, mut runner_sees) = mpsc::unbounded_channel();
    let (_runner_says, replies) = mpsc::unbounded_channel();
    let bridge = OpencodeBridge::new(
        models(),
        BridgeSession {
            session_id: "s".to_owned(),
            model: "vercel/anthropic/claude-haiku-5.5".to_owned(),
            identity: None,
            instructions: None,
        },
    );
    let (sender, mut session_sees) = BridgeTransport::new(
        FakeRunner {
            sent: to_runner,
            replies,
        },
        bridge,
        owner(),
        Arc::new(Memory("")),
        Arc::new(Sonnet),
    )
    .split();
    sender
        .send(acp_out(
            json!({"jsonrpc": "2.0", "id": 5, "method": "session/set_config_option",
            "params": {"sessionId": "ses_1", "configId": "model", "value": "fireworks/kimi-k3"}}),
        ))
        .await
        .expect("answered");
    let answer = value_in(session_sees.recv().await.expect("the answer"));
    assert_eq!(answer["id"], json!(5));
    assert!(answer["error"].is_object());
    assert!(runner_sees.try_recv().is_err());
}

/// Messages that are not ACP pass through untouched.
#[tokio::test]
async fn events_pass_through() {
    let (to_runner, _runner_sees) = mpsc::unbounded_channel();
    let (runner_says, replies) = mpsc::unbounded_channel();
    let bridge = OpencodeBridge::new(
        models(),
        BridgeSession {
            session_id: "s".to_owned(),
            model: "auto".to_owned(),
            identity: None,
            instructions: None,
        },
    );
    let (sender, mut session_sees) = BridgeTransport::new(
        FakeRunner {
            sent: to_runner,
            replies,
        },
        bridge,
        owner(),
        Arc::new(Memory("")),
        Arc::new(Sonnet),
    )
    .split();
    runner_says
        .send(ToServerMessage::Event {
            event: agent_runtime_protocol::domain::schema::v0::SystemEvent::AcpReady,
        })
        .expect("send");
    assert!(matches!(
        session_sees.recv().await,
        Some(ToServerMessage::Event { .. })
    ));
    // The session side closes once both the runner and our sender are gone.
    drop(runner_says);
    drop(sender);
    assert!(session_sees.recv().await.is_none());
}

/// A session on Auto over a fake runner that opened on Haiku: the sender,
/// what the runner sees, what it says, and what the session sees.
async fn auto_session_on_haiku() -> (
    BridgeSender<mpsc::UnboundedSender<ToRuntimeMessage>>,
    mpsc::UnboundedReceiver<ToRuntimeMessage>,
    mpsc::UnboundedSender<ToServerMessage>,
    mpsc::UnboundedReceiver<ToServerMessage>,
) {
    let (to_runner, runner_sees) = mpsc::unbounded_channel();
    let (runner_says, replies) = mpsc::unbounded_channel();
    let bridge = OpencodeBridge::new(
        models(),
        BridgeSession {
            session_id: "s".to_owned(),
            model: "auto".to_owned(),
            identity: None,
            instructions: None,
        },
    );
    let transport = BridgeTransport::new(
        FakeRunner {
            sent: to_runner,
            replies,
        },
        bridge,
        owner(),
        Arc::new(Memory("m")),
        Arc::new(Sonnet),
    );
    let (sender, mut session_sees) = transport.split();
    runner_says
        .send(acp_in(json!({"jsonrpc": "2.0", "id": 1, "result": {"sessionId": "ses_1",
            "configOptions": [{"id": "model", "currentValue": "anthropic/anthropic--claude-haiku-5-5", "options": []}]}})))
        .expect("send");
    session_sees.recv().await.expect("the answer");
    (sender, runner_sees, runner_says, session_sees)
}

fn prompt_message() -> ToRuntimeMessage {
    acp_out(
        json!({"jsonrpc": "2.0", "id": 2, "method": "session/prompt",
        "params": {"sessionId": "ses_1", "prompt": [{"type": "text", "text": "Plan my quarter."}]}}),
    )
}

/// A switch the runner rejects fails the prompt with a plain, retriable
/// error for its id; the prompt never reaches the runner on the old model.
#[tokio::test]
async fn a_rejected_model_switch_is_not_sent_on_the_old_model() {
    let (sender, mut runner_sees, runner_says, mut session_sees) = auto_session_on_haiku().await;
    let prompt = tokio::spawn(async move { sender.send(prompt_message()).await });
    let switch = value_of(runner_sees.recv().await.expect("the switch"));
    runner_says
        .send(acp_in(json!({"jsonrpc": "2.0", "id": switch["id"],
            "error": {"code": -32602, "message": "unknown model"}})))
        .expect("send");
    prompt.await.expect("joined").expect("answered");

    let answer = value_in(session_sees.recv().await.expect("the refusal"));
    assert_eq!(answer["id"], json!(2));
    assert_eq!(answer["error"]["message"], json!(MODEL_SWITCH_FAILED));
    assert_eq!(answer["error"]["data"]["retriable"], json!(true));
    assert!(runner_sees.try_recv().is_err(), "the prompt was not sent");
}

/// A switch that is never answered times out the same way.
#[tokio::test(start_paused = true)]
async fn a_timed_out_model_switch_is_not_sent_on_the_old_model() {
    let (sender, mut runner_sees, _runner_says, mut session_sees) = auto_session_on_haiku().await;
    let prompt = tokio::spawn(async move { sender.send(prompt_message()).await });
    let switch = value_of(runner_sees.recv().await.expect("the switch"));
    assert_eq!(switch["method"], json!("session/set_config_option"));
    prompt.await.expect("joined").expect("answered");

    let answer = value_in(session_sees.recv().await.expect("the refusal"));
    assert_eq!(answer["id"], json!(2));
    assert_eq!(answer["error"]["message"], json!(MODEL_SWITCH_FAILED));
    assert!(runner_sees.try_recv().is_err(), "the prompt was not sent");
}

/// A chat that falls back to the in-process agent leaves no runner billing:
/// its instances are deleted.
#[tokio::test]
async fn an_abandoned_runner_is_deleted() {
    let runners = agent_harness::testing::helpers::containers::MockContainerManager::new();
    abandon_runner(&runners, AgentSessionId::new())
        .await
        .expect("the deletion task ran");
    assert_eq!(runners.torn_down(), 1);
}

fn facts(delivery: agent_inmem::domain::engine::ReplyDelivery) -> SessionFacts {
    SessionFacts {
        id: AgentSessionId::new(),
        owner: model_owner::Owner::User(owner()),
        billing: Default::default(),
        unattended: matches!(delivery, agent_inmem::domain::engine::ReplyDelivery::Unseen),
        delivery,
        model: "anthropic/claude-sonnet-5-5".to_owned(),
        identity: None,
        instructions: Some("Draft routines.".to_owned()),
        acp_session_id: None,
    }
}

/// A routine draft stays in process, where its guard is, even for an owner
/// on opencode; a chat, seen or read whole, may still go to a runner.
#[test]
fn a_routine_draft_never_goes_to_a_runner() {
    use agent_inmem::domain::engine::ReplyDelivery;
    assert!(!may_run_on_runner(&facts(ReplyDelivery::Unseen)));
    assert!(may_run_on_runner(&facts(ReplyDelivery::Streamed)));
    assert!(may_run_on_runner(&facts(ReplyDelivery::Whole)));
}
