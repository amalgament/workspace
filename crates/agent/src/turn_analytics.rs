//! One product-analytics record per finished agent turn (`ai_turn_finished`).
//!
//! `$ai_generation` covers each provider call that was sent or refused; this
//! covers the turn around them, including turns that ended before any call
//! (admission refused, model unavailable, message too long). A record holds
//! the model, the outcome, a fixed failure reason, a step flag and a
//! duration. It has no field for a prompt, a reply or an error's text, so none
//! can be sent.

#[cfg(test)]
mod test;

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use macro_user_id::user_id::MacroUserIdStr;
use serde_json::{Map, Value, json};

use crate::turn_failure::{TurnFailureHint, turn_failure_hint};

/// How a turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnOutcome {
    /// The model finished its reply.
    Succeeded,
    /// The person (or a newer turn) stopped it.
    Cancelled,
    /// It ended with an error.
    Failed,
}

impl TurnOutcome {
    fn name(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }
}

/// Why a turn failed, as a fixed value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnFailureReason {
    /// The prompt is over the model's or the prepaid limit.
    TooLarge,
    /// The model cannot run or be funded for the request.
    ModelUnsupported,
    /// The payer's credit cannot cover it.
    NoCredit,
    /// The payer's monthly spending limit has no room.
    LimitReached,
    /// The organization has its most AI calls in flight
    /// (`FinancialError::Busy`).
    Busy,
    /// Not let in for a reason that is about the person's access, not
    /// credit (signed out on the platform, a support seat with no budget, no
    /// linked organization).
    NotAdmitted,
    /// The provider answered with an error.
    ProviderError,
    /// The session ended the turn for making no progress or for looping on
    /// tool calls (`turn_timed_out`, `turn_runaway`).
    Stalled,
    /// The connection to the runtime ended with the turn in flight: the
    /// runtime crashed or went away.
    Disconnected,
    /// Anything else: ours to fix.
    EngineError,
}

impl TurnFailureReason {
    /// The value sent as `failure_reason`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::TooLarge => "too_large",
            Self::ModelUnsupported => "model_unsupported",
            Self::NoCredit => "no_credit",
            Self::LimitReached => "limit_reached",
            Self::Busy => "busy",
            Self::NotAdmitted => "not_admitted",
            Self::ProviderError => "provider_error",
            Self::Stalled => "stalled",
            Self::Disconnected => "disconnected",
            Self::EngineError => "engine_error",
        }
    }

    /// The reason for a failure with error text `message`. Our own refusals
    /// are recognised by their text ([`turn_failure_hint`]); a provider's
    /// error by the marks rig and our metered client put on it. The text is
    /// read here and never kept.
    #[must_use]
    pub fn from_message(message: &str) -> Self {
        if let Some(hint) = turn_failure_hint(message) {
            return match hint {
                // Past a tiered model's standard price is a prompt too
                // large for a funded call.
                TurnFailureHint::TooLarge | TurnFailureHint::PastStandardPrice => Self::TooLarge,
                TurnFailureHint::ModelUnsupported => Self::ModelUnsupported,
                TurnFailureHint::NoCredit => Self::NoCredit,
                TurnFailureHint::LimitReached => Self::LimitReached,
                TurnFailureHint::Busy => Self::Busy,
                // Our gateway out of its own credit: an outage, not the
                // person's.
                TurnFailureHint::ProviderUnavailable => Self::ProviderError,
            };
        }
        let message = message.to_lowercase();
        // The turn's own refusals before any call: a message over the
        // model's limit, and an agent key for another provider's models.
        if message.contains("this message is too long") {
            return Self::TooLarge;
        }
        if message.contains("api key. choose a") {
            return Self::ModelUnsupported;
        }
        if PROVIDER.iter().any(|mark| message.contains(mark)) {
            Self::ProviderError
        } else {
            Self::EngineError
        }
    }

    /// The reason for a turn its runtime answered with a JSON-RPC error of
    /// `message` and `data`: the `code` an object `data` carries
    /// ([`Self::from_code`]), else the text a string `data` carries or the
    /// message ([`Self::from_message`]). Every runtime's refusal reads the
    /// same way through this; the text is read here and never kept.
    #[must_use]
    pub fn from_error(message: &str, data: Option<&Value>) -> Self {
        match data {
            Some(Value::Object(data)) => data
                .get("code")
                .and_then(Value::as_str)
                .map_or(Self::EngineError, Self::from_code),
            Some(Value::String(text)) => Self::from_message(text),
            _ => Self::from_message(message),
        }
    }

    /// The reason for a turn refused at admission with public error `code`
    /// (`AiAdmissionError::code`), the turn's own `model_unavailable`, or a
    /// session's stop of a stuck or looping turn.
    #[must_use]
    pub fn from_code(code: &str) -> Self {
        match code {
            "ai_allowance_exhausted"
            | "ai_free_allowance_exhausted"
            | "ai_overage_payment_failed" => Self::NoCredit,
            "ai_overage_limit_reached" => Self::LimitReached,
            "ai_session_ended"
            | "ai_support_no_budget"
            | "ai_platform_not_linked"
            | "model_access_denied" => Self::NotAdmitted,
            "model_unavailable" => Self::ModelUnsupported,
            // The session's watchdog and runaway guard (`agent_session`).
            "turn_timed_out" | "turn_runaway" => Self::Stalled,
            _ => Self::EngineError,
        }
    }
}

/// Lowercased marks of a provider's error in a failure's text: rig's
/// completion errors and an HTTP status from the provider.
const PROVIDER: [&str; 6] = [
    "providererror",
    "provider error",
    "httperror",
    "http error",
    "invalid status code",
    "status code",
];

/// One finished turn.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnRecord {
    /// The person the turn ran for.
    pub user: MacroUserIdStr<'static>,
    /// The feature label analytics groups by (`agent_session`).
    pub feature: &'static str,
    /// The model the turn ran on (wire id).
    pub model: String,
    /// How it ended.
    pub outcome: TurnOutcome,
    /// Why it failed, when it did.
    pub failure_reason: Option<TurnFailureReason>,
    /// Whether any tool call finished before the turn ended.
    pub steps_done: bool,
    /// From the turn's start to its end.
    pub duration: Duration,
}

impl TurnRecord {
    /// The `ai_turn_finished` event properties, without identity or groups
    /// (the host adds those).
    #[must_use]
    pub fn properties(&self) -> Map<String, Value> {
        let mut properties = Map::new();
        properties.insert("model".to_owned(), json!(self.model));
        properties.insert("feature".to_owned(), json!(self.feature));
        properties.insert("outcome".to_owned(), json!(self.outcome.name()));
        if let Some(reason) = self.failure_reason {
            properties.insert("failure_reason".to_owned(), json!(reason.name()));
        }
        properties.insert("steps_done".to_owned(), json!(self.steps_done));
        properties.insert(
            "duration_ms".to_owned(),
            json!(u64::try_from(self.duration.as_millis()).unwrap_or(u64::MAX)),
        );
        properties
    }
}

/// Receives each finished turn. Must return at once and never fail the turn.
pub trait TurnObserver: Send + Sync {
    /// Record one finished turn.
    fn observe(&self, record: TurnRecord);
}

static OBSERVER: OnceLock<Arc<dyn TurnObserver>> = OnceLock::new();

/// Install the process's turn observer, once at startup. Returns `false`
/// when one was already installed (the first one stays).
pub fn install_turn_observer(observer: Arc<dyn TurnObserver>) -> bool {
    OBSERVER.set(observer).is_ok()
}

/// Hand a record to the installed observer; builds it only when one is.
pub fn observe_turn(record: impl FnOnce() -> TurnRecord) {
    if let Some(observer) = OBSERVER.get() {
        observer.observe(record());
    }
}
