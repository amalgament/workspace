use super::*;
use crate::domain::opencode::runner_config::RunnerModel;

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
            RunnerModel::new("vercel/openai/gpt-6.2-sol", "GPT-6.2 Sol", None),
        ]
        .into_iter()
        .flatten(),
    ))
}

fn bridge(model: &str) -> OpencodeBridge {
    OpencodeBridge::new(
        models(),
        BridgeSession {
            session_id: "0190f0c1-0000-7000-8000-000000000001".to_owned(),
            model: model.to_owned(),
            identity: Some("Macro (@macro)".to_owned()),
            instructions: Some("Answer in French.".to_owned()),
        },
    )
}

fn prompt(id: i64, text: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "session/prompt",
           "params": {"sessionId": "ses_1", "prompt": [{"type": "text", "text": text}]}})
}

fn sent(to: ToRunner) -> (Vec<(String, Value)>, Value) {
    match to {
        ToRunner::Send { before, message } => (before, message),
        ToRunner::Answer(answer) => panic!("answered instead of sending: {answer}"),
    }
}

/// The runner's `session/new` result, on its config default with its own
/// bundled catalog and coding modes.
fn new_result(id: i64, current: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": {
    "sessionId": "ses_1",
    "configOptions": [
        {"id": "model", "category": "model", "type": "select", "currentValue": current,
         "options": [{"value": "anthropic/claude-fable-5", "name": "anthropic/Claude Fable 5"},
                     {"value": current, "name": "whatever"}]},
        {"id": "effort", "currentValue": "default", "options": [{"value": "low"}]},
        {"id": "mode", "category": "mode", "currentValue": "build", "options": [{"value": "build"}, {"value": "plan"}]},
    ]}})
}

fn forwarded(from: FromRunner) -> Value {
    match from {
        FromRunner::Forward(message) => message,
        FromRunner::Internal { id, .. } => panic!("internal answer {id} reached the session"),
    }
}

#[test]
fn session_setup_goes_out_with_no_mcp_servers() {
    let mut bridge = bridge("vercel/anthropic/claude-sonnet-5.5");
    for method in ["session/new", "session/load", "session/resume"] {
        let (before, message) = sent(bridge.to_runner(
            json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": {"cwd": "/workspace/repo",
                   "mcpServers": [{"type": "http", "name": "macro", "url": "https://egress/mcp-macro"}]}}),
            Turn::default(),
        ));
        assert!(before.is_empty());
        assert_eq!(message["params"]["mcpServers"], json!([]), "{method}");
        assert_eq!(message["params"]["cwd"], json!("/workspace/repo"));
    }
}

/// The runner reports its own catalog and modes; the session sees Auto and
/// the runner's models by their picker ids, its own choice as current, and
/// no coding mode.
#[test]
fn the_model_option_is_the_sessions_and_coding_modes_are_dropped() {
    let mut bridge = bridge("vercel/anthropic/claude-sonnet-5.5");
    let answer =
        forwarded(bridge.from_runner(new_result(1, "anthropic/anthropic--claude-haiku-5-5")));
    let options = answer["result"]["configOptions"]
        .as_array()
        .expect("options");
    let ids: Vec<_> = options.iter().map(|option| option["id"].clone()).collect();
    assert_eq!(ids, vec![json!("model"), json!("effort")]);
    assert_eq!(
        options[0]["currentValue"],
        json!("vercel/anthropic/claude-sonnet-5.5")
    );
    assert_eq!(
        options[0]["options"],
        json!([
            {"value": "auto", "name": "Auto"},
            {"value": "vercel/anthropic/claude-haiku-5.5", "name": "Claude Haiku 5.5"},
            {"value": "vercel/anthropic/claude-sonnet-5.5", "name": "Claude Sonnet 5.5"},
            {"value": "vercel/openai/gpt-6.2-sol", "name": "GPT-6.2 Sol"},
        ])
    );
    assert_eq!(bridge.acp_session(), Some("ses_1"));
}

/// The first prompt switches the runner to the session's model and carries
/// the identity, instructions, session note and memory; a later one carries
/// only the memory and switches nothing when the runner is already there.
#[test]
fn prompts_carry_the_context_and_run_on_the_sessions_model() {
    let mut bridge = bridge("vercel/anthropic/claude-sonnet-5.5");
    forwarded(bridge.from_runner(new_result(1, "anthropic/anthropic--claude-haiku-5-5")));

    let (before, message) = sent(bridge.to_runner(
        prompt(2, "How many loans close this month?"),
        Turn {
            memory: Some("Team: a mortgage broker."),
            auto_model: None,
        },
    ));
    assert_eq!(before.len(), 1);
    let (id, switch) = &before[0];
    assert_eq!(switch["method"], json!("session/set_config_option"));
    assert_eq!(switch["params"]["configId"], json!("model"));
    assert_eq!(
        switch["params"]["value"],
        json!("anthropic/anthropic--claude-sonnet-5-5")
    );
    assert_eq!(switch["params"]["sessionId"], json!("ses_1"));
    let blocks = message["params"]["prompt"].as_array().expect("blocks");
    assert_eq!(blocks.len(), 2);
    let context = blocks[0]["text"].as_str().expect("context");
    for part in [
        "You are Macro (@macro).",
        "Answer in French.",
        "agent session 0190f0c1-0000-7000-8000-000000000001",
        "<user_memory>\nTeam: a mortgage broker.\n</user_memory>",
    ] {
        assert!(context.contains(part), "{part} missing from {context}");
    }
    assert_eq!(blocks[1]["text"], json!("How many loans close this month?"));

    // The switch's answer is the bridge's, never the session's.
    let answered = bridge.from_runner(json!({"jsonrpc": "2.0", "id": id, "result": {"configOptions": [
        {"id": "model", "currentValue": "anthropic/anthropic--claude-sonnet-5-5", "options": []}]}}));
    assert_eq!(
        answered,
        FromRunner::Internal {
            id: id.clone(),
            ok: true
        }
    );

    let (before, message) = sent(bridge.to_runner(
        prompt(3, "And next month?"),
        Turn {
            memory: Some("Team: a mortgage broker."),
            auto_model: None,
        },
    ));
    assert!(before.is_empty());
    let context = message["params"]["prompt"][0]["text"]
        .as_str()
        .expect("context");
    assert!(context.starts_with("<runner_rules>"));
    assert!(context.contains("<user_memory>"));
    assert!(!context.contains("Answer in French."));
}

/// Every prompt leads with the runner's rules (RUNNER.md), first and later
/// prompts alike, and copies in no turn id: direct calls are bound to the
/// running turn on the server side.
#[test]
fn every_prompt_opens_with_the_runner_rules_and_no_turn_id() {
    let mut bridge = bridge("vercel/anthropic/claude-sonnet-5.5");
    forwarded(bridge.from_runner(new_result(1, "anthropic/anthropic--claude-sonnet-5-5")));
    for turn in [
        "0190f0c1-0000-7000-8000-0000000000a1",
        "0190f0c1-0000-7000-8000-0000000000a2",
    ] {
        let mut message = prompt(0, "Run the report.");
        message["id"] = json!(turn);
        let (_, message) = sent(bridge.to_runner(message, Turn::default()));
        let context = message["params"]["prompt"][0]["text"]
            .as_str()
            .expect("context");
        assert!(context.starts_with("<runner_rules>\n# Amalgament"), "{context}");
        assert!(context.contains("SearchTools"), "{context}");
        assert!(!context.contains("turn_id"), "{context}");
        assert!(!context.contains(turn), "{context}");
    }
}

#[test]
fn a_prompt_with_nothing_to_add_carries_only_the_rules() {
    let mut bridge = OpencodeBridge::new(
        models(),
        BridgeSession {
            session_id: "s".to_owned(),
            model: "vercel/anthropic/claude-haiku-5.5".to_owned(),
            identity: None,
            instructions: None,
        },
    );
    forwarded(bridge.from_runner(new_result(1, "anthropic/anthropic--claude-haiku-5-5")));
    sent(bridge.to_runner(prompt(2, "hi"), Turn::default()));
    let (before, message) = sent(bridge.to_runner(prompt(3, "again"), Turn::default()));
    assert!(before.is_empty());
    // Only the runner's rules lead it.
    let blocks = message["params"]["prompt"].as_array().expect("blocks");
    assert_eq!(blocks.len(), 2);
    assert_eq!(
        blocks[0]["text"],
        json!(format!("<runner_rules>\n{}\n</runner_rules>", RUNNER_RULES.trim()))
    );
    assert_eq!(blocks[1]["text"], json!("again"));
}

/// Auto is chosen per turn by the caller: the runner is moved to the turn's
/// model, and the session still shows Auto.
#[test]
fn an_auto_session_runs_each_turn_on_the_callers_choice() {
    let mut bridge = bridge("auto");
    assert!(bridge.on_auto());
    let answer =
        forwarded(bridge.from_runner(new_result(1, "anthropic/anthropic--claude-haiku-5-5")));
    assert_eq!(
        answer["result"]["configOptions"][0]["currentValue"],
        json!("auto")
    );

    // Auto's default is Haiku 5.5, already the runner's.
    let (before, _) = sent(bridge.to_runner(prompt(2, "hi"), Turn::default()));
    assert!(before.is_empty());

    let (before, _) = sent(bridge.to_runner(
        prompt(3, "Plan my quarter."),
        Turn {
            memory: None,
            auto_model: Some("anthropic/claude-sonnet-5-5"),
        },
    ));
    assert_eq!(before.len(), 1);
    assert_eq!(
        before[0].1["params"]["value"],
        json!("anthropic/anthropic--claude-sonnet-5-5")
    );
}

/// A change to a model the runner runs goes out as opencode's id, and is
/// the session's choice once the runner accepts it; one it cannot run is
/// refused without reaching the runner.
#[test]
fn model_changes_are_translated_or_refused() {
    let mut bridge = bridge("vercel/anthropic/claude-sonnet-5.5");
    let (_, message) = sent(bridge.to_runner(
        json!({"jsonrpc": "2.0", "id": 7, "method": "session/set_config_option",
               "params": {"sessionId": "ses_1", "configId": "model", "value": "vercel/openai/gpt-6.2-sol"}}),
        Turn::default(),
    ));
    assert_eq!(
        message["params"]["value"],
        json!("anthropic/openai--gpt-6-2-sol")
    );
    assert_eq!(bridge.chosen_model(), "vercel/anthropic/claude-sonnet-5.5");
    let answer = forwarded(bridge.from_runner(
        json!({"jsonrpc": "2.0", "id": 7, "result": {"configOptions": [
        {"id": "model", "currentValue": "anthropic/openai--gpt-6-2-sol", "options": []}]}}),
    ));
    assert_eq!(bridge.chosen_model(), "vercel/openai/gpt-6.2-sol");
    assert_eq!(
        answer["result"]["configOptions"][0]["currentValue"],
        json!("vercel/openai/gpt-6.2-sol")
    );

    let refused = bridge.to_runner(
        json!({"jsonrpc": "2.0", "id": 8, "method": "session/set_config_option",
               "params": {"sessionId": "ses_1", "configId": "model", "value": "fireworks/kimi-k3"}}),
        Turn::default(),
    );
    let ToRunner::Answer(answer) = refused else {
        panic!("a model the runner cannot run reached it");
    };
    assert_eq!(answer["id"], json!(8));
    assert_eq!(answer["error"]["code"], json!(-32602));
    assert_eq!(bridge.chosen_model(), "vercel/openai/gpt-6.2-sol");

    // A rejected change leaves the choice where it was.
    sent(bridge.to_runner(
        json!({"jsonrpc": "2.0", "id": 9, "method": "session/set_model",
               "params": {"sessionId": "ses_1", "modelId": "vercel/anthropic/claude-haiku-5.5"}}),
        Turn::default(),
    ));
    forwarded(
        bridge.from_runner(
            json!({"jsonrpc": "2.0", "id": 9, "error": {"code": -1, "message": "no"}}),
        ),
    );
    assert_eq!(bridge.chosen_model(), "vercel/openai/gpt-6.2-sol");
}

#[test]
fn only_the_compact_command_is_offered() {
    let mut bridge = bridge("auto");
    let update = forwarded(bridge.from_runner(json!({"jsonrpc": "2.0", "method": "session/update", "params": {
        "sessionId": "ses_1", "update": {"sessionUpdate": "available_commands_update", "availableCommands": [
            {"name": "init"}, {"name": "review"}, {"name": "goal"}, {"name": "compact"}]}}})));
    assert_eq!(
        update["params"]["update"]["availableCommands"],
        json!([{"name": "compact"}])
    );
}

#[test]
fn whether_a_model_runs_on_the_runner() {
    let models = models();
    assert!(OpencodeBridge::runs(&models, "auto"));
    assert!(OpencodeBridge::runs(&models, "anthropic/claude-sonnet-5-5"));
    assert!(!OpencodeBridge::runs(&models, "fireworks/kimi-k3"));
    assert!(!OpencodeBridge::runs(&RunnerModels::default(), "auto"));
}

#[test]
fn prompt_text_reads_only_prompts() {
    assert_eq!(prompt_text(&prompt(1, "hello")).as_deref(), Some("hello"));
    assert_eq!(prompt_text(&json!({"method": "session/new"})), None);
}

/// A message larger than one message may be is refused with the same
/// notice `agent_inmem` gives, and never reaches the runner: opencode
/// would compact it away, and the prompt's hidden turn context with it.
#[test]
fn a_message_too_long_for_one_message_is_refused_before_the_runner() {
    let mut bridge = bridge("vercel/anthropic/claude-haiku-5.5");
    let window = models()
        .for_picker("vercel/anthropic/claude-haiku-5.5")
        .map(|model| model.prompt_window)
        .expect("haiku runs on the runner");
    // Half the window in tokens, at three bytes a token, plus one token.
    let over = usize::try_from(window / 2 * 3 + 3).expect("fits");
    match bridge.to_runner(prompt(7, &"x".repeat(over)), Turn::default()) {
        ToRunner::Answer(answer) => {
            assert_eq!(answer["id"], json!(7));
            assert_eq!(answer["error"]["code"], json!(INVALID_PARAMS));
            assert_eq!(answer["error"]["message"], json!(MESSAGE_TOO_LONG));
        }
        ToRunner::Send { message, .. } => {
            panic!("sent a message too long to the runner: {}", message["id"])
        }
    }
    // A message within the limit still goes out.
    let within = usize::try_from(window / 2 * 3 - 30).expect("fits");
    let (_, message) = sent(bridge.to_runner(prompt(8, &"x".repeat(within)), Turn::default()));
    assert_eq!(message["id"], json!(8));
}
