//! The ACP traffic between a chat session and its opencode runner, rewritten
//! so the session keeps behaving as the in-process Macro agent's.
//!
//! Pure: it reads and writes raw JSON-RPC messages and owns no transport.
//! The transport around it ([`ToRunner::Send`]) sends a message's `before`
//! requests first, waits for each one's answer, then sends the message.
//!
//! What it does, each the counterpart of something `agent_inmem` does in
//! its own loop:
//! - `session/new`, `load` and `resume` go out with no `mcpServers`: the
//!   runner declares the egress `macro` and `macro_internal` servers itself,
//!   with opencode's Code Mode wrapper off. Connected apps are reached
//!   through the public tools for them (`ReadConnection`, `CallConnection`),
//!   found with `SearchTools`.
//! - every `session/prompt` carries the runner's rules (RUNNER.md) and the
//!   owner's memory (personal and the team's business memory) as a leading
//!   text block, and the first one also
//!   carries the session's identity and instructions and the session note;
//!   `agent_inmem` puts these in its system prompt;
//! - before a prompt, the runner is switched to the session's model with an
//!   internal `session/set_config_option` when it is on another one. An
//!   Auto session's model is chosen per turn by the caller (the same
//!   `AutoModelSelector` `agent_inmem` asks) and passed in [`Turn`];
//! - a model change from the session goes out as opencode's id for it, and
//!   one the runner cannot run is refused without reaching it;
//! - the model option the runner reports is replaced by ours (Auto and the
//!   runner's models, by their picker ids and names), its `mode` option
//!   (build, plan) is dropped, and of its slash commands only `compact` is
//!   kept: the rest are coding commands.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Value, json};

use agent_runtime_protocol::domain::turn::MESSAGE_TOO_LONG;

use super::runner_config::{RUNNER_RULES, RunnerModels};
use crate::domain::agent::compaction::message_too_long;
use crate::domain::models::{AUTO_MODEL, resolve};

#[cfg(test)]
mod test;

/// The ACP config option that holds the model.
pub const MODEL_OPTION: &str = "model";

/// The runner's options the session never offers: opencode's coding modes.
const DROPPED_OPTIONS: [&str; 1] = ["mode"];

/// The runner's slash commands the session offers.
const KEPT_COMMANDS: [&str; 1] = ["compact"];

/// The prefix of the ids of the bridge's own requests to the runner, never
/// one the session uses.
const INTERNAL_ID_PREFIX: &str = "amalgament-opencode-bridge-";

/// JSON-RPC's invalid-params code, for a model the runner cannot run.
const INVALID_PARAMS: i64 = -32602;

/// What the bridge knows about the session it serves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeSession {
    /// The session id, for the note that tells the agent how to search the
    /// conversation's earlier part.
    pub session_id: String,
    /// The session's model, as its row stores it (a picker id, or Auto).
    pub model: String,
    /// The session's agent, as `agent_inmem` names it (`Name (@handle)`).
    pub identity: Option<String>,
    /// The session's instructions.
    pub instructions: Option<String>,
}

/// What one prompt needs that only the caller can fetch.
#[derive(Debug, Clone, Copy, Default)]
pub struct Turn<'a> {
    /// The owner's memory block, or `None` when there is none or it failed
    /// to load (the turn runs without it, as on `agent_inmem`).
    pub memory: Option<&'a str>,
    /// The routable model an Auto session's turn runs on. Ignored when the
    /// session is not on Auto; `None` on Auto means Auto's default.
    pub auto_model: Option<&'a str>,
}

/// What to do with one message on its way to the runner.
#[derive(Debug, Clone, PartialEq)]
pub enum ToRunner {
    /// Send `before` in order, waiting for each one's answer
    /// ([`FromRunner::Internal`]), then `message`.
    Send {
        /// The bridge's own requests, each with its id.
        before: Vec<(String, Value)>,
        /// The message itself, rewritten.
        message: Value,
    },
    /// Send nothing; answer the session with this.
    Answer(Value),
}

/// What to do with one message from the runner.
#[derive(Debug, Clone, PartialEq)]
pub enum FromRunner {
    /// Pass it to the session, rewritten.
    Forward(Value),
    /// The answer to the bridge's own request `id`: never the session's.
    Internal {
        /// The request's id.
        id: String,
        /// Whether the runner accepted it.
        ok: bool,
    },
}

/// The bridge for one session's connection to its runner.
#[derive(Debug)]
pub struct OpencodeBridge {
    models: Arc<RunnerModels>,
    session: BridgeSession,
    /// The model the session chose (a picker id or Auto).
    chosen: String,
    /// opencode's id of the model the runner is on, as it last reported.
    runner_model: Option<String>,
    /// The runner's session id, once `session/new`/`load`/`resume` answered.
    acp_session: Option<String>,
    prompted: bool,
    next_internal: u64,
    internal: HashSet<String>,
    /// The session's own model changes in flight, by request id: applied to
    /// [`Self::chosen`] only once the runner accepts them.
    changes: HashMap<String, String>,
}

impl OpencodeBridge {
    /// A bridge for `session` over the runner's `models`.
    #[must_use]
    pub fn new(models: Arc<RunnerModels>, session: BridgeSession) -> Self {
        let chosen = session.model.clone();
        Self {
            models,
            session,
            chosen,
            runner_model: None,
            acp_session: None,
            prompted: false,
            next_internal: 0,
            internal: HashSet::new(),
            changes: HashMap::new(),
        }
    }

    /// Whether the session's model can run on the runner at all: Auto when
    /// its default can, any other model when the runner offers it.
    #[must_use]
    pub fn runs(models: &RunnerModels, model: &str) -> bool {
        models.for_picker(resolve(model)).is_some()
    }

    /// Whether the next prompt needs an Auto choice from the caller.
    #[must_use]
    pub fn on_auto(&self) -> bool {
        self.chosen == AUTO_MODEL
    }

    /// The model the session chose, as the picker names it.
    #[must_use]
    pub fn chosen_model(&self) -> &str {
        &self.chosen
    }

    /// Rewrite one message from the session.
    pub fn to_runner(&mut self, mut message: Value, turn: Turn<'_>) -> ToRunner {
        let method = method(&message).map(str::to_owned);
        match method.as_deref() {
            Some("session/new" | "session/load" | "session/resume") => {
                if let Some(params) = message.get_mut("params").and_then(Value::as_object_mut) {
                    params.insert("mcpServers".to_owned(), json!([]));
                }
                ToRunner::Send {
                    before: Vec::new(),
                    message,
                }
            }
            Some("session/set_config_option")
                if message["params"]["configId"].as_str() == Some(MODEL_OPTION) =>
            {
                let wanted = message["params"]["value"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                self.change_model(message, "value", wanted)
            }
            Some("session/set_model") => {
                let wanted = message["params"]["modelId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                self.change_model(message, "modelId", wanted)
            }
            Some("session/prompt") => self.prompt(message, turn),
            _ => ToRunner::Send {
                before: Vec::new(),
                message,
            },
        }
    }

    /// Rewrite one message from the runner.
    pub fn from_runner(&mut self, mut message: Value) -> FromRunner {
        if method(&message).is_none()
            && let Some(id) = message.get("id").map(id_key)
        {
            let ok = message.get("result").is_some();
            if ok {
                self.note_result(&message["result"]);
            }
            if self.internal.remove(&id) {
                return FromRunner::Internal { id, ok };
            }
            if let Some(wanted) = self.changes.remove(&id)
                && ok
            {
                self.chosen = wanted;
            }
            if let Some(options) = message
                .get_mut("result")
                .and_then(|result| result.get_mut("configOptions"))
            {
                self.rewrite_options(options);
            }
            return FromRunner::Forward(message);
        }
        if method(&message) == Some("session/update") {
            let update = &mut message["params"]["update"];
            match update["sessionUpdate"].as_str() {
                Some("config_option_update") => {
                    self.note_options(&update["configOptions"]);
                    if let Some(options) = update.get_mut("configOptions") {
                        self.rewrite_options(options);
                    }
                }
                Some("available_commands_update") => {
                    if let Some(commands) = update
                        .get_mut("availableCommands")
                        .and_then(Value::as_array_mut)
                    {
                        commands.retain(|command| {
                            command["name"]
                                .as_str()
                                .is_some_and(|name| KEPT_COMMANDS.contains(&name))
                        });
                    }
                }
                _ => {}
            }
        }
        FromRunner::Forward(message)
    }

    fn change_model(&mut self, mut message: Value, field: &str, wanted: String) -> ToRunner {
        let Some(target) = self.models.for_picker(resolve(&wanted)) else {
            return ToRunner::Answer(json!({
                "jsonrpc": "2.0",
                "id": message.get("id").cloned().unwrap_or(Value::Null),
                "error": {
                    "code": INVALID_PARAMS,
                    "message": "That model is not available in this conversation yet. Choose another one.",
                },
            }));
        };
        message["params"][field] = Value::String(target.opencode_model());
        if let Some(id) = message.get("id").map(id_key) {
            self.changes.insert(id, wanted);
        }
        ToRunner::Send {
            before: Vec::new(),
            message,
        }
    }

    fn prompt(&mut self, mut message: Value, turn: Turn<'_>) -> ToRunner {
        let routable = if self.on_auto() {
            turn.auto_model
                .unwrap_or_else(|| resolve(AUTO_MODEL))
                .to_owned()
        } else {
            self.chosen.clone()
        };
        // A message larger than one message may be is refused here, as
        // `agent_inmem` refuses it: opencode would compact it, losing the
        // prompt's hidden turn context with it.
        if let Some(model) = self.models.for_picker(&routable)
            && prompt_too_long(&message, model.prompt_window)
        {
            return ToRunner::Answer(json!({
                "jsonrpc": "2.0",
                "id": message.get("id").cloned().unwrap_or(Value::Null),
                "error": {"code": INVALID_PARAMS, "message": MESSAGE_TOO_LONG},
            }));
        }
        let mut before = Vec::new();
        if let Some(target) = self
            .models
            .for_picker(&routable)
            .map(|model| model.opencode_model())
            && self.runner_model.as_deref() != Some(target.as_str())
        {
            let session_id = message["params"]["sessionId"].clone();
            let id = self.internal_id();
            before.push((
                id.clone(),
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "session/set_config_option",
                    "params": {"sessionId": session_id, "configId": MODEL_OPTION, "value": target},
                }),
            ));
        }
        let context = self.context(turn.memory);
        if !context.is_empty()
            && let Some(prompt) = message["params"]
                .get_mut("prompt")
                .and_then(Value::as_array_mut)
        {
            prompt.insert(0, json!({"type": "text", "text": context}));
        }
        self.prompted = true;
        ToRunner::Send { before, message }
    }

    /// The text that leads a prompt: on every prompt the runner's rules
    /// (RUNNER.md; the runner reads no instructions file, so an image built
    /// before direct tools cannot contradict them) and the memory, and on
    /// the first the session's identity, instructions and note. The chat AI
    /// calls workspace tools directly, bound to the running turn on the
    /// server side, so no turn id and no SDK guidance are copied in.
    fn context(&self, memory: Option<&str>) -> String {
        let mut parts = vec![format!(
            "<runner_rules>\n{}\n</runner_rules>",
            RUNNER_RULES.trim()
        )];
        if !self.prompted {
            if let Some(identity) = self
                .session
                .identity
                .as_deref()
                .filter(|text| !text.trim().is_empty())
            {
                parts.push(format!("<you>\nYou are {identity}.\n</you>"));
            }
            if let Some(instructions) = self
                .session
                .instructions
                .as_deref()
                .filter(|text| !text.trim().is_empty())
            {
                parts.push(format!(
                    "<session_instructions>\n{instructions}\n</session_instructions>"
                ));
            }
            parts.push(format!(
                "<agent_session>\nThis conversation is agent session {}. Once it grows long, its \
                 earlier part is summarized to keep it within your context. To find the exact words \
                 of anything said earlier, search the workspace's content scoped to this agent \
                 session.\n</agent_session>",
                self.session.session_id
            ));
        }
        if let Some(memory) = memory.filter(|text| !text.trim().is_empty()) {
            parts.push(format!("<user_memory>\n{memory}\n</user_memory>"));
        }
        parts.join("\n\n")
    }

    fn internal_id(&mut self) -> String {
        self.next_internal += 1;
        let id = format!("{INTERNAL_ID_PREFIX}{}", self.next_internal);
        self.internal.insert(id.clone());
        id
    }

    /// Remember the runner's session and model from a result.
    fn note_result(&mut self, result: &Value) {
        if let Some(session) = result["sessionId"].as_str() {
            self.acp_session = Some(session.to_owned());
        }
        self.note_options(&result["configOptions"]);
    }

    fn note_options(&mut self, options: &Value) {
        if let Some(current) =
            model_option(options).and_then(|option| option["currentValue"].as_str())
        {
            self.runner_model = Some(current.to_owned());
        }
    }

    /// Replace the runner's model option with the session's, and drop the
    /// options the session never offers.
    fn rewrite_options(&self, options: &mut Value) {
        let Some(list) = options.as_array_mut() else {
            return;
        };
        list.retain(|option| {
            option["id"]
                .as_str()
                .is_none_or(|id| !DROPPED_OPTIONS.contains(&id))
        });
        for option in list.iter_mut() {
            if option["id"].as_str() != Some(MODEL_OPTION) {
                continue;
            }
            // The session's own choice, Auto included: the runner is put on
            // it before every prompt, whatever it started on.
            let current = self.chosen.clone();
            let mut choices = Vec::new();
            if Self::runs(&self.models, AUTO_MODEL) {
                choices.push(json!({"value": AUTO_MODEL, "name": "Auto"}));
            }
            choices.extend(
                self.models
                    .all()
                    .iter()
                    .map(|model| json!({"value": model.picker_id, "name": model.name})),
            );
            option["currentValue"] = Value::String(current);
            option["options"] = Value::Array(choices);
        }
    }

    /// The runner's session id, once it answered one.
    #[must_use]
    pub fn acp_session(&self) -> Option<&str> {
        self.acp_session.as_deref()
    }
}

fn method(message: &Value) -> Option<&str> {
    message.get("method").and_then(Value::as_str)
}

/// A JSON-RPC id as a map key: a string as itself, anything else as its JSON.
fn id_key(id: &Value) -> String {
    id.as_str().map_or_else(|| id.to_string(), str::to_owned)
}

fn model_option(options: &Value) -> Option<&Value> {
    options
        .as_array()?
        .iter()
        .find(|option| option["id"].as_str() == Some(MODEL_OPTION))
}

/// The text of a `session/prompt`'s text blocks, for choosing an Auto
/// session's model. `None` for any other message.
#[must_use]
pub fn prompt_text(message: &Value) -> Option<String> {
    if method(message) != Some("session/prompt") {
        return None;
    }
    let blocks = message["params"]["prompt"].as_array()?;
    Some(
        blocks
            .iter()
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// Whether a `session/prompt`'s own blocks take more of a model's funded
/// `window` than one message may, measured as `agent_inmem` measures a
/// prompt: text, attachment names and links, embedded text, and images.
fn prompt_too_long(message: &Value, window: u64) -> bool {
    let Some(blocks) = message["params"]["prompt"].as_array() else {
        return false;
    };
    let mut bytes = 0usize;
    let mut images = 0u64;
    for block in blocks {
        let text = |key: &str| block[key].as_str().map_or(0, str::len);
        match block["type"].as_str() {
            Some("image") => images += 1,
            Some("resource_link") => bytes += text("name") + text("uri"),
            Some("resource") => {
                bytes += block["resource"]["text"].as_str().map_or(0, str::len)
                    + block["resource"]["uri"].as_str().map_or(0, str::len);
            }
            _ => bytes += text("text"),
        }
    }
    message_too_long(bytes, images, window)
}
