//! Every failed `/model/v1/messages` call, as one Anthropic error envelope.
//!
//! The sandbox's agent (opencode's Anthropic client) reads a failed call's
//! body as `{"type":"error","error":{"type","message"}}`: anything else, a
//! plain-text body or a provider's own JSON, reaches it as an unreadable
//! error, and the person sees a generic failure. So every refusal of ours and
//! every upstream answer that is not a success is rewritten here into that
//! shape, with a safe message in plain words and a stable `code` beside it.
//! A provider's own body never passes through: it can name the gateway, its
//! accounts, or prices. Fees, margins and per-message costs never appear.
//!
//! The statuses are chosen for what the client does with them: 429, 503,
//! 504 and 529 are retried with backoff; 413 with "prompt is too long" makes
//! it compact the conversation; 400, 402 and 403 end the call.

use serde_json::{Value, json};

#[cfg(test)]
mod test;

/// Why a model call failed, as clients map it to their own words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelErrorCode {
    /// The workspace has no credit left for the call.
    OutOfCredit,
    /// Too many calls at once; the client retries shortly.
    RateLimited,
    /// The model or its route did not answer in time.
    TimedOut,
    /// The conversation is over the model's or the workspace's size limit.
    TooLong,
    /// The provider is unavailable (an outage, or our route's own account).
    ProviderDown,
    /// The model refused or cannot run this request.
    ModelRefused,
    /// The model is not offered in this workspace.
    NotOffered,
    /// The session may not call models (it is not billable).
    NotBillable,
}

/// One failed call's answer: a status and an Anthropic error body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelErrorAnswer {
    /// The HTTP status to answer with.
    pub status: u16,
    /// Why, as a stable code.
    pub code: ModelErrorCode,
    /// The JSON body.
    pub body: String,
}

/// The size-limit answer's message: Anthropic's own wording for a context
/// overflow, which opencode and Claude Code read as "compact and retry".
pub const TOO_LONG_MESSAGE: &str = "prompt is too long: the conversation is over this workspace's AI size limit of 200000 tokens. Summarize the conversation and continue.";

impl ModelErrorCode {
    /// The code as the envelope carries it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OutOfCredit => "out_of_credit",
            Self::RateLimited => "rate_limited",
            Self::TimedOut => "timed_out",
            Self::TooLong => "too_long",
            Self::ProviderDown => "provider_down",
            Self::ModelRefused => "model_refused",
            Self::NotOffered => "not_offered",
            Self::NotBillable => "not_billable",
        }
    }

    /// What the person reads. Never an amount, a fee or a provider name.
    #[must_use]
    pub fn message(self) -> &'static str {
        match self {
            Self::OutOfCredit => {
                "There isn't enough credit left for this request. Add credits, or pick a less expensive model."
            }
            Self::RateLimited => "AI is busy with other requests right now. Try again in a moment.",
            Self::TimedOut => "The model took too long to answer. Try again.",
            Self::TooLong => TOO_LONG_MESSAGE,
            Self::ProviderDown => {
                "AI is temporarily unavailable. Please try again in a few minutes."
            }
            Self::ModelRefused => {
                "The selected model can't handle this request. Pick another model."
            }
            Self::NotOffered => "That model is not offered in this workspace. Pick another model.",
            Self::NotBillable => "This session is not billable, so it cannot call AI models.",
        }
    }

    /// The HTTP status a fresh refusal of ours is answered with.
    #[must_use]
    pub fn status(self) -> u16 {
        match self {
            Self::OutOfCredit => 402,
            Self::RateLimited => 429,
            Self::TimedOut => 504,
            Self::TooLong => 413,
            Self::ProviderDown => 503,
            Self::ModelRefused | Self::NotOffered => 400,
            Self::NotBillable => 403,
        }
    }

    /// Anthropic's error type for the code.
    fn anthropic_type(self) -> &'static str {
        match self {
            Self::OutOfCredit => "billing_error",
            Self::RateLimited => "rate_limit_error",
            Self::TimedOut => "timeout_error",
            Self::TooLong | Self::ModelRefused | Self::NotOffered => "invalid_request_error",
            Self::ProviderDown => "overloaded_error",
            Self::NotBillable => "permission_error",
        }
    }

    /// The envelope for this code with its own status.
    #[must_use]
    pub fn answer(self) -> ModelErrorAnswer {
        self.answer_with_status(self.status())
    }

    fn answer_with_status(self, status: u16) -> ModelErrorAnswer {
        ModelErrorAnswer {
            status,
            code: self,
            body: envelope(self).to_string(),
        }
    }
}

/// The Anthropic error body for `code`.
#[must_use]
pub fn envelope(code: ModelErrorCode) -> Value {
    json!({
        "type": "error",
        "error": {
            "type": code.anthropic_type(),
            "message": code.message(),
            "code": code.as_str(),
        },
    })
}

/// An upstream answer that was not a success, rewritten into our envelope.
/// The status is kept where a client acts on it (a retryable 429 or 5xx);
/// the body is never passed on.
#[must_use]
pub fn from_upstream(status: u16, body: &str) -> ModelErrorAnswer {
    let lowered = body.to_lowercase();
    let says = |marks: &[&str]| marks.iter().any(|mark| lowered.contains(mark));
    // Our own gateway out of its balance talks about credit, but it is an
    // outage for the person, never their credit.
    if status == 402 || says(&["insufficient_funds", "positive credit balance is required"]) {
        return ModelErrorCode::ProviderDown.answer();
    }
    if says(&[
        "prompt is too long",
        "context length",
        "context_length_exceeded",
        "context window",
        "maximum context",
        "input is too long",
    ]) || status == 413
    {
        return ModelErrorCode::TooLong.answer();
    }
    match status {
        429 => ModelErrorCode::RateLimited.answer(),
        408 | 504 => ModelErrorCode::TimedOut.answer_with_status(504),
        500..=599 => {
            // 529 is Anthropic's overloaded; 500, 502 and 503 are outages.
            // Each stays retryable for the client.
            let status = if matches!(status, 500 | 502 | 503 | 529) {
                status
            } else {
                503
            };
            ModelErrorCode::ProviderDown.answer_with_status(status)
        }
        // Our route's own key or account refused: an outage for the person.
        401 | 403 => ModelErrorCode::ProviderDown.answer(),
        404 => ModelErrorCode::NotOffered.answer(),
        _ => ModelErrorCode::ModelRefused.answer(),
    }
}
