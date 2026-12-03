//! Keeping each request of a turn's tool loop under a prompt budget.
//!
//! A turn that calls many tools grows its prompt with every result, and a
//! funded (prepaid) call past its model's input ceiling is refused, ending
//! the turn mid-task. Before each model request, [`PromptBudgetHook`]
//! estimates the prompt and, when it would pass [`TRIM_AT`] percent of the
//! budget, replaces the content of the oldest tool results in the history
//! with a short stub until it fits. Tool call names, ids and arguments stay,
//! so every call keeps its result and the conversation stays valid for the
//! provider. The request's own prompt (the latest results) and the
//! [`KEEP_RECENT`] results before it are never trimmed.
//!
//! The estimate is calibrated on the provider's own count: after each
//! response, the prompt tokens it reports, less the estimated size of the
//! messages sent, is the fixed part (system prompt, tool definitions). The
//! next request is that fixed part plus its messages' estimated size.
//!
//! The patch is per request: the turn's history keeps every result whole,
//! and the trim is made again, from the same oldest results, each time.

use std::sync::{Arc, Mutex};

use rig_agent::agent::hook::{
    AgentHook, CompletionCall, CompletionCallAction, HookContext, ModelTurnAction,
    ModelTurnFinished, RequestPatch,
};
use rig_core::OneOrMany;
use rig_core::completion::Usage;
use rig_core::message::{Message, ToolResultContent, UserContent};

use crate::WireProtocol;

/// What a trimmed tool result reads as.
pub const TRIMMED_RESULT: &str = "[earlier tool output trimmed to fit; re-run the tool if needed]";

/// The share of the budget, in percent, past which old results are trimmed.
pub const TRIM_AT: u64 = 90;

/// How many of the latest tool results in the history stay whole, beside
/// the request's own prompt.
pub const KEEP_RECENT: usize = 2;

/// Bytes of message per token. Low, since tool results are JSON full of
/// identifiers, which take more tokens than prose; an overestimate only
/// trims a little early.
const BYTES_PER_TOKEN: u64 = 3;

/// The estimated size of `messages`, in tokens.
#[must_use]
pub fn estimate_tokens(messages: &[Message]) -> u64 {
    messages
        .iter()
        .map(|message| {
            u64::try_from(serde_json::to_vec(message).map_or(0, |json| json.len()))
                .unwrap_or(u64::MAX)
                / BYTES_PER_TOKEN
        })
        .fold(0, u64::saturating_add)
}

/// The prompt tokens a provider reported for one request, on `protocol`:
/// Anthropic reports cache reads and writes apart from the rest of the
/// input; the other protocols count them in it.
fn reported_prompt(protocol: WireProtocol, usage: &Usage) -> u64 {
    match protocol {
        WireProtocol::Anthropic => usage
            .input_tokens
            .saturating_add(usage.cached_input_tokens)
            .saturating_add(usage.cache_creation_input_tokens),
        WireProtocol::Responses | WireProtocol::ChatCompletions | WireProtocol::Gemini => {
            usage.input_tokens
        }
    }
}

/// `history` with the content of its oldest tool results replaced by
/// [`TRIMMED_RESULT`] until `fixed` tokens, the history and `prompt` fit in
/// `target`. The [`KEEP_RECENT`] latest results stay whole. `None` when
/// nothing needed trimming or nothing could be.
#[must_use]
pub fn trim_history(
    history: &[Message],
    prompt: &Message,
    fixed: u64,
    target: u64,
) -> Option<Vec<Message>> {
    let mut total = fixed
        .saturating_add(estimate_tokens(history))
        .saturating_add(estimate_tokens(std::slice::from_ref(prompt)));
    if total <= target {
        return None;
    }
    // Every untrimmed tool result in the history, oldest first, as
    // (message index, content index).
    let mut results: Vec<(usize, usize)> = Vec::new();
    for (index, message) in history.iter().enumerate() {
        if let Message::User { content } = message {
            for (part, item) in content.iter().enumerate() {
                if let UserContent::ToolResult(result) = item
                    && !is_trimmed(&result.content)
                {
                    results.push((index, part));
                }
            }
        }
    }
    let trimmable = results.len().saturating_sub(KEEP_RECENT);
    if trimmable == 0 {
        return None;
    }
    let mut trimmed = history.to_vec();
    let mut changed = false;
    for &(index, part) in results.iter().take(trimmable) {
        if total <= target {
            break;
        }
        let Some(Message::User { content }) = trimmed.get_mut(index) else {
            continue;
        };
        let before = estimate_tokens(std::slice::from_ref(&Message::User {
            content: content.clone(),
        }));
        if let Some(UserContent::ToolResult(result)) = content.iter_mut().nth(part) {
            result.content = OneOrMany::one(ToolResultContent::text(TRIMMED_RESULT));
            changed = true;
        }
        let after = estimate_tokens(std::slice::from_ref(&Message::User {
            content: content.clone(),
        }));
        total = total.saturating_sub(before.saturating_sub(after));
    }
    changed.then_some(trimmed)
}

fn is_trimmed(content: &OneOrMany<ToolResultContent>) -> bool {
    content.len() == 1
        && matches!(content.first_ref(), ToolResultContent::Text(text) if text.text == TRIMMED_RESULT)
}

#[derive(Default)]
struct Calibration {
    /// Prompt tokens outside the messages (system prompt, tool
    /// definitions), from the last response's reported usage.
    fixed: Option<u64>,
    /// The estimated size of the messages last sent.
    sent: u64,
}

/// What a run learned about its prompt: the tokens outside its messages
/// (system prompt, tool definitions), as the provider's own count of the
/// last request showed. A host that keeps a conversation within a window
/// adds this to its messages' size, since they are only part of what is
/// sent. Clones share one reading.
#[derive(Clone, Debug, Default)]
pub struct PromptMeter(Arc<Mutex<Option<u64>>>);

impl PromptMeter {
    /// Prompt tokens outside the messages, once a response reported its
    /// usage.
    #[must_use]
    pub fn fixed_tokens(&self) -> Option<u64> {
        self.0.lock().ok().and_then(|reading| *reading)
    }

    fn record(&self, fixed: u64) {
        if let Ok(mut reading) = self.0.lock() {
            *reading = Some(fixed);
        }
    }
}

/// rig hook trimming old tool results so each request stays under
/// [`TRIM_AT`] percent of `budget` prompt tokens (see the module docs).
#[derive(Clone)]
pub(crate) struct PromptBudgetHook {
    budget: u64,
    protocol: WireProtocol,
    calibration: Arc<Mutex<Calibration>>,
    meter: Option<PromptMeter>,
}

impl PromptBudgetHook {
    /// A hook trimming to `budget` (`None` trims nothing) and reporting
    /// the prompt's fixed part to `meter`.
    pub(crate) fn new(
        budget: Option<u64>,
        protocol: WireProtocol,
        meter: Option<PromptMeter>,
    ) -> Self {
        Self {
            budget: budget.unwrap_or(u64::MAX),
            protocol,
            calibration: Arc::default(),
            meter,
        }
    }

    fn target(&self) -> u64 {
        self.budget / 100 * TRIM_AT
    }
}

impl AgentHook for PromptBudgetHook {
    async fn on_completion_call(
        &self,
        _ctx: &HookContext,
        event: CompletionCall<'_>,
    ) -> CompletionCallAction {
        let Ok(mut calibration) = self.calibration.lock() else {
            return CompletionCallAction::Continue;
        };
        let fixed = calibration.fixed.unwrap_or(0);
        let trimmed = trim_history(event.history, event.prompt, fixed, self.target());
        let history = trimmed.as_deref().unwrap_or(event.history);
        calibration.sent = estimate_tokens(history)
            .saturating_add(estimate_tokens(std::slice::from_ref(event.prompt)));
        match trimmed {
            Some(history) => {
                tracing::info!(
                    budget = self.budget,
                    "trimmed old tool results so the request fits its prompt budget"
                );
                CompletionCallAction::patch(RequestPatch::new().history(history))
            }
            None => CompletionCallAction::Continue,
        }
    }

    async fn on_model_turn_finished(
        &self,
        _ctx: &HookContext,
        event: ModelTurnFinished<'_>,
    ) -> ModelTurnAction {
        let reported = reported_prompt(self.protocol, &event.usage);
        if reported > 0
            && let Ok(mut calibration) = self.calibration.lock()
        {
            let fixed = reported.saturating_sub(calibration.sent);
            calibration.fixed = Some(fixed);
            if let Some(meter) = &self.meter {
                meter.record(fixed);
            }
        }
        ModelTurnAction::Continue
    }
}

#[cfg(test)]
#[path = "test/test_prompt_budget.rs"]
mod test;
