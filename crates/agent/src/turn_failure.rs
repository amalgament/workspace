//! Plain words for a turn that failed for a reason the person can act on:
//! the conversation is too large for the model or past its standard price,
//! the model cannot run the request, or there is not enough credit (or
//! spending limit) for it. Anything else stays a
//! generic failure; its detail goes to the logs, never to the person.

#[cfg(test)]
mod test;

/// A failure the person can do something about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnFailureHint {
    /// The prompt is over the model's window.
    TooLarge,
    /// The prompt is past the size where a tiered model's long price starts
    /// (`MeteringError::PastStandardPrice`).
    PastStandardPrice,
    /// The model refuses or cannot be funded for this request.
    ModelUnsupported,
    /// The payer's credit cannot cover the request's hold.
    NoCredit,
    /// The payer's monthly spending limit has no room for the request.
    LimitReached,
    /// Our AI gateway cannot serve anyone right now (its balance is spent).
    /// Never about the person's chat or credit.
    ProviderUnavailable,
    /// The organization has its most AI calls in flight
    /// (`FinancialError::Busy`): try again in a moment.
    Busy,
}

impl TurnFailureHint {
    /// Every hint, so a reader of stored replies can recognise each one.
    pub const ALL: [Self; 7] = [
        Self::TooLarge,
        Self::PastStandardPrice,
        Self::ModelUnsupported,
        Self::NoCredit,
        Self::LimitReached,
        Self::ProviderUnavailable,
        Self::Busy,
    ];

    /// What the person is told. Short, never an amount of credit.
    #[must_use]
    pub fn message(self) -> &'static str {
        match self {
            Self::TooLarge => {
                "This chat got too long for the selected model. Start a new chat, or pick a model with more room."
            }
            Self::PastStandardPrice => {
                "This conversation is past the selected model's standard price, so compact or switch model."
            }
            Self::ModelUnsupported => {
                "The selected model can't handle this request. Pick another model."
            }
            Self::NoCredit => {
                "There isn't enough credit left for this request. Add credits, or pick a less expensive model."
            }
            Self::LimitReached => {
                "This workspace has reached its monthly spending limit. An owner can raise it at https://account.amalgament.com/billing."
            }
            Self::ProviderUnavailable => {
                "AI is temporarily unavailable. Please try again in a few minutes."
            }
            Self::Busy => {
                "AI is busy with other requests right now. Try again in a moment, or add credit."
            }
        }
    }
}

impl TurnFailureHint {
    /// [`Self::message`] naming the model the turn ran on, where the reason
    /// is about that model.
    #[must_use]
    pub fn message_for(self, model: &str) -> String {
        match self {
            Self::TooLarge => format!(
                "This chat got too long for {model}. Start a new chat, or pick a model with more room."
            ),
            Self::PastStandardPrice => format!(
                "This conversation is past {model}'s standard price, so compact or switch model."
            ),
            Self::ModelUnsupported
            | Self::NoCredit
            | Self::LimitReached
            | Self::ProviderUnavailable
            | Self::Busy => self.message().to_owned(),
        }
    }
}

/// Text in a failure's message, lowercased, that marks a prompt too large:
/// the providers' context-window errors.
const TOO_LARGE: [&str; 10] = [
    "context length",
    "context_length_exceeded",
    "context window",
    "maximum context",
    "prompt is too long",
    "input is too long",
    "exceeds the model's input token limit",
    "exceeded model token limit",
    "input token length too long",
    "range of input length",
];

/// Text that marks our AI gateway out of its own credit
/// (`MeteringError::GatewayUnavailable`, or Vercel's raw 402 answer): checked
/// before everything else, since the raw answer talks about credit.
const PROVIDER_UNAVAILABLE: [&str; 3] = [
    "ai is temporarily unavailable",
    "insufficient_funds",
    "positive credit balance is required",
];

/// Text that marks an organization with its most AI calls in flight
/// (`FinancialError::Busy`).
const BUSY: [&str; 1] = ["ai is busy with other requests"];

/// Text that marks a tiered model's prompt past its standard price
/// (`MeteringError::PastStandardPrice`).
const PAST_STANDARD_PRICE: [&str; 1] = ["'s standard price, so compact or switch model"];

/// Text that marks a model that cannot run the request: no funded profile
/// or price for it, a provider refusing the request's settings, or the
/// gateway serving it from none of its pinned providers
/// (`MeteringError::GatewayRouteUnserved`, or Vercel's raw answer).
const UNSUPPORTED: [&str; 5] = [
    "provider usage or execution budget support is not verified",
    "has no price",
    "maximum tokens you requested exceeds the model limit",
    "no longer serves this model from its approved providers",
    "no available providers match",
];

/// Text that marks a hold the payer's credit cannot cover
/// (`FinancialError::InsufficientCredit`).
const NO_CREDIT: [&str; 1] = ["not enough prepaid credit"];

/// Text that marks a hold the payer's monthly spending limit has no room for
/// (`FinancialError::SpendLimitReached`). Not a provider's own account limit,
/// which is ours to fix and stays generic.
const LIMIT: [&str; 1] = ["the workspace's monthly spending limit is reached"];

/// Text of the other refusals a funded call can meet before or instead of a
/// provider: a stopped or replayed run, a scope whose attribution does not
/// match, and funding or rates the journal refuses. None of them is
/// resolved by sending the same request again.
const OTHER_REFUSALS: [&str; 7] = [
    "replayed financial admission",
    "financial run stopped",
    "financial request attribution mismatch",
    "financial capability unavailable",
    "immutable financial rate unavailable",
    "financial rate provider/model mismatch",
    "funding authorization denied",
];

/// Whether `message` (a failed call's error text) is our own refusal to run
/// or fund the call, as opposed to a provider or network failure. A refusal
/// is never transient: background work that meets one stops, and never
/// retries the same request. [`turn_failure_hint`] says what to tell the
/// person.
#[must_use]
pub fn is_funding_refusal(message: &str) -> bool {
    let lowered = message.to_lowercase();
    turn_failure_hint(message).is_some() || OTHER_REFUSALS.iter().any(|mark| lowered.contains(mark))
}

/// The hint for a turn that failed with `message` (its error's text), if
/// the failure is one the person can act on.
#[must_use]
pub fn turn_failure_hint(message: &str) -> Option<TurnFailureHint> {
    let message = message.to_lowercase();
    let any = |marks: &[&str]| marks.iter().any(|mark| message.contains(mark));
    if any(&PROVIDER_UNAVAILABLE) {
        Some(TurnFailureHint::ProviderUnavailable)
    } else if any(&BUSY) {
        Some(TurnFailureHint::Busy)
    } else if any(&NO_CREDIT) {
        Some(TurnFailureHint::NoCredit)
    } else if any(&LIMIT) {
        Some(TurnFailureHint::LimitReached)
    } else if any(&PAST_STANDARD_PRICE) {
        Some(TurnFailureHint::PastStandardPrice)
    } else if any(&TOO_LARGE) {
        Some(TurnFailureHint::TooLarge)
    } else if any(&UNSUPPORTED) {
        Some(TurnFailureHint::ModelUnsupported)
    } else {
        None
    }
}
