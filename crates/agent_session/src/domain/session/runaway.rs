//! The runaway guard: a turn that keeps calling tools without getting
//! anywhere is stopped, whatever engine runs it.
//!
//! Counted from the runtime's own `session/update` frames, so it holds for
//! every runtime the session actor carries. A turn trips the guard when it
//! starts more than [`RunawayGuard::max_calls`] tool calls, or makes the same
//! call with the same arguments and gets the same result more than
//! [`RunawayGuard::max_repeats`] times in a row. A repeated call whose result
//! changed (a status read while a run finishes, a check after a pause) is
//! progress and starts that call's count over; a result is compared by a
//! hash of its `rawOutput` (or `content`), and a runtime that reports none
//! counts every repeat as before. A call's arguments are read when it ends (its `completed` or
//! `failed` update), from the newest `rawInput` it carried: a runtime may
//! announce a call with `{}` and stream the arguments after (OpenCode
//! does), and keying that first frame made every call to one tool look
//! identical. Calls started while a person is being asked (a permission request
//! or a question) are not counted. The actor then stops the turn as the turn
//! watchdog does, ending it with [`TURN_RUNAWAY`].

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use agent_client_protocol::schema::v1::RequestId;
use agent_client_protocol::{RawJsonRpcMessage, RawJsonRpcParams};
use serde_json::Value;

#[cfg(test)]
mod test;

/// What the person reads when a turn was stopped for looping.
pub const TURN_RUNAWAY: &str = "I wasn't making progress, so I stopped. Here's what I found so far; tell me how you'd like to continue.";

/// The stable code a stopped runaway turn's error carries.
pub const TURN_RUNAWAY_CODE: &str = "turn_runaway";

/// The default most tool calls one turn may start.
pub const DEFAULT_MAX_TOOL_CALLS: u32 = 40;

/// The default most times one turn may make the same call.
pub const DEFAULT_MAX_REPEATS: u8 = 3;

/// A session connection's runaway guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunawayGuard {
    max_calls: u32,
    max_repeats: u8,
}

impl Default for RunawayGuard {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_TOOL_CALLS, DEFAULT_MAX_REPEATS)
    }
}

impl RunawayGuard {
    /// Stop a turn past `max_calls` tool calls, or past `max_repeats` of one
    /// identical call.
    #[must_use]
    pub fn new(max_calls: u32, max_repeats: u8) -> Self {
        Self {
            max_calls,
            max_repeats,
        }
    }

    /// The most tool calls one turn may start.
    #[must_use]
    pub fn max_calls(&self) -> u32 {
        self.max_calls
    }

    /// The most times one turn may make the same call.
    #[must_use]
    pub fn max_repeats(&self) -> u8 {
        self.max_repeats
    }
}

/// Which limit a turn passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Runaway {
    /// More tool calls than the limit.
    TooManyCalls(u32),
    /// The same call with the same arguments more often than the limit.
    Repeated(u8),
}

impl Runaway {
    /// The trigger's name, for telemetry.
    pub(crate) fn trigger(self) -> &'static str {
        match self {
            Self::TooManyCalls(_) => "too_many_calls",
            Self::Repeated(_) => "repeated_call",
        }
    }
}

/// One turn's tool calls so far.
#[derive(Debug, Default)]
pub(crate) struct TurnCalls {
    turn: Option<RequestId>,
    calls: u32,
    started: HashSet<String>,
    /// The newest arguments each call has carried so far.
    inputs: HashMap<String, Value>,
    /// Each call's tool name, from whichever update carried it.
    names: HashMap<String, String>,
    /// A hash of the newest result each unfinished call has carried.
    outputs: HashMap<String, u64>,
    keyed: HashSet<String>,
    /// Per identical call: its last result's hash and how many times in a
    /// row it returned that result.
    repeats: HashMap<String, (Option<u64>, u8)>,
}

impl TurnCalls {
    /// Forget everything, for a turn that ended.
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Count `frame` toward `turn` under `guard`; `Some` once it passes a
    /// limit. A frame of another turn starts the count over.
    pub(crate) fn observe(
        &mut self,
        guard: RunawayGuard,
        turn: &RequestId,
        frame: &RawJsonRpcMessage,
    ) -> Option<Runaway> {
        if self.turn.as_ref() != Some(turn) {
            self.clear();
            self.turn = Some(turn.clone());
        }
        let update = tool_update(frame)?;
        let id = update.get("toolCallId").and_then(Value::as_str)?;
        if update.get("sessionUpdate").and_then(Value::as_str) == Some("tool_call")
            && self.started.insert(id.to_owned())
        {
            self.calls = self.calls.saturating_add(1);
            if self.calls > guard.max_calls {
                return Some(Runaway::TooManyCalls(self.calls));
            }
        }
        if let Some(input) = update.get("rawInput").filter(|input| !input.is_null()) {
            self.inputs.insert(id.to_owned(), input.clone());
        }
        if let Some(name) = update
            .get("_meta")
            .and_then(|meta| meta.get("macro"))
            .and_then(|meta| meta.get("toolName"))
            .or_else(|| update.get("title"))
            .and_then(Value::as_str)
        {
            self.names.insert(id.to_owned(), name.to_owned());
        }
        if let Some(output) = update
            .get("rawOutput")
            .or_else(|| update.get("content"))
            .filter(|output| !output.is_null())
        {
            self.outputs.insert(id.to_owned(), digest(output));
        }
        let ended = matches!(
            update.get("status").and_then(Value::as_str),
            Some("completed" | "failed")
        );
        if !ended {
            return None;
        }
        let input = self.inputs.get(id)?;
        if !self.keyed.insert(id.to_owned()) {
            return None;
        }
        let output = self.outputs.remove(id);
        let name = self.names.get(id).map_or("", String::as_str);
        let key = format!("{name}\u{0}{input}");
        let (last, seen) = self.repeats.entry(key).or_insert((output, 0));
        if *last == output {
            *seen = seen.saturating_add(1);
        } else {
            *last = output;
            *seen = 1;
        }
        (*seen > guard.max_repeats).then_some(Runaway::Repeated(*seen))
    }
}

/// A result's fingerprint: only equality matters, within one process.
fn digest(output: &Value) -> u64 {
    let mut hasher = DefaultHasher::new();
    output.to_string().hash(&mut hasher);
    hasher.finish()
}

/// The `update` of a `session/update` about a tool call, if `frame` is one.
fn tool_update(frame: &RawJsonRpcMessage) -> Option<&serde_json::Map<String, Value>> {
    let RawJsonRpcMessage::Notification(notification) = frame else {
        return None;
    };
    if notification.method.as_ref() != "session/update" {
        return None;
    }
    let Some(RawJsonRpcParams::Object(params)) = notification.params.as_ref() else {
        return None;
    };
    let update = params.get("update")?.as_object()?;
    matches!(
        update.get("sessionUpdate").and_then(Value::as_str),
        Some("tool_call" | "tool_call_update")
    )
    .then_some(update)
}
