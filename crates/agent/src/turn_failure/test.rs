use super::*;
use crate::MeteringError;
use ai_usage::financial::FinancialError;

/// Our own refusals map to their hint through their real text.
#[test]
fn metering_refusals_get_plain_hints() {
    for (error, hint) in [
        (
            MeteringError::PastStandardPrice("openai/gpt-6.2-sol".to_owned()),
            TurnFailureHint::PastStandardPrice,
        ),
        (
            MeteringError::GatewayUnavailable,
            TurnFailureHint::ProviderUnavailable,
        ),
        (
            MeteringError::Financial(FinancialError::Busy),
            TurnFailureHint::Busy,
        ),
        (
            MeteringError::Unsupported,
            TurnFailureHint::ModelUnsupported,
        ),
        (
            MeteringError::Unpriced("vercel/x/y".to_owned()),
            TurnFailureHint::ModelUnsupported,
        ),
        (
            MeteringError::Financial(FinancialError::InsufficientCredit),
            TurnFailureHint::NoCredit,
        ),
        (
            MeteringError::Financial(FinancialError::SpendLimitReached),
            TurnFailureHint::LimitReached,
        ),
    ] {
        // As the turn sees it: wrapped in the provider error's text.
        let message = format!("CompletionError: HttpError: {error}");
        assert_eq!(turn_failure_hint(&message), Some(hint), "{message}");
    }
}

/// Providers' over-window and over-output refusals get the same hints.
#[test]
fn provider_refusals_get_plain_hints() {
    for (message, hint) in [
        (
            "400 This model's maximum context length is 128000 tokens",
            TurnFailureHint::TooLarge,
        ),
        (
            "ValidationException: Input is too long for requested model",
            TurnFailureHint::TooLarge,
        ),
        (
            "400 The maximum tokens you requested exceeds the model limit of 10000",
            TurnFailureHint::ModelUnsupported,
        ),
    ] {
        assert_eq!(turn_failure_hint(message), Some(hint), "{message}");
    }
}

/// Anything else stays generic, and no hint names an amount.
#[test]
fn other_failures_get_no_hint_and_hints_name_no_amount() {
    assert_eq!(turn_failure_hint("connection reset by peer"), None);
    assert_eq!(
        turn_failure_hint(&MeteringError::Financial(FinancialError::FundingDenied).to_string()),
        None
    );
    for hint in TurnFailureHint::ALL {
        let message = hint.message();
        assert!(!message.contains('$') && !message.chars().any(|c| c.is_ascii_digit()));
        assert!(!message.contains('\u{2014}'));
    }
}

/// A too-long chat names its model and says what to do.
#[test]
fn a_too_long_chat_names_its_model() {
    assert_eq!(
        TurnFailureHint::TooLarge.message_for("Claude Haiku 5.5"),
        "This chat got too long for Claude Haiku 5.5. Start a new chat, or pick a model with more room."
    );
    assert_eq!(
        TurnFailureHint::NoCredit.message_for("Claude Haiku 5.5"),
        TurnFailureHint::NoCredit.message()
    );
}

/// The spending-limit hint tells the person an owner can raise the limit,
/// and a provider's own account limit (ours to fix) stays generic.
#[test]
fn a_spending_limit_names_the_owner_and_a_provider_limit_stays_generic() {
    assert!(TurnFailureHint::LimitReached.message().starts_with(
        "This workspace has reached its monthly spending limit. An owner can raise it"
    ));
    assert_eq!(
        turn_failure_hint(
            "Account acct-example1 is suspended, possibly due to reaching the monthly spending limit"
        ),
        None
    );
}

/// Our gateway out of its own credit is never "too long" and never the
/// person's credit, whether it reaches the turn as our error or as Vercel's
/// raw 402 answer.
#[test]
fn a_gateway_out_of_credit_is_unavailable_not_too_long_or_no_credit() {
    for message in [
        format!("CompletionError: HttpError: {}", MeteringError::GatewayUnavailable),
        r#"CompletionError: HttpError: Invalid status code 402 Payment Required with message: {"error":{"message":"A positive credit balance is required to use this API.","type":"insufficient_funds"}}"#.to_owned(),
    ] {
        assert_eq!(
            turn_failure_hint(&message),
            Some(TurnFailureHint::ProviderUnavailable),
            "{message}"
        );
    }
    let said = TurnFailureHint::ProviderUnavailable.message_for("GPT-6.2 Sol");
    assert_eq!(
        said,
        "AI is temporarily unavailable. Please try again in a few minutes."
    );
    assert!(!said.contains("long") && !said.contains("credit"), "{said}");
}

/// Every refusal of our own, from its real text, is a refusal; a provider
/// outage is not, so only the outage is retried.
#[test]
fn funding_refusals_are_told_apart_from_outages() {
    for refusal in [
        MeteringError::Stopped.to_string(),
        MeteringError::Replayed.to_string(),
        MeteringError::AttributionMismatch.to_string(),
        MeteringError::Unsupported.to_string(),
        MeteringError::PastStandardPrice("anthropic/claude-haiku-5-5".to_owned()).to_string(),
        MeteringError::GatewayUnavailable.to_string(),
        MeteringError::Financial(FinancialError::Busy).to_string(),
        MeteringError::Financial(FinancialError::InsufficientCredit).to_string(),
        MeteringError::Financial(FinancialError::SpendLimitReached).to_string(),
        MeteringError::Financial(FinancialError::CapabilityUnavailable).to_string(),
        MeteringError::Financial(FinancialError::FundingDenied).to_string(),
        MeteringError::Financial(FinancialError::RateUnavailable).to_string(),
        format!("http client error: {}", MeteringError::Stopped),
    ] {
        assert!(is_funding_refusal(&refusal), "{refusal}");
    }
    for outage in [
        "provider returned 529 overloaded",
        "error sending request: connection reset",
        "operation timed out",
    ] {
        assert!(!is_funding_refusal(outage), "{outage}");
    }
}

/// A model the gateway serves from none of its pinned providers tells the
/// person to pick another model, whether it reaches the turn as our error or
/// as Vercel's raw answer.
#[test]
fn a_stale_gateway_route_is_model_unsupported() {
    for message in [
        format!(
            "CompletionError: HttpError: {}",
            MeteringError::GatewayRouteUnserved
        ),
        r#"CompletionError: HttpError: Invalid status code 400 Bad Request with message: {"error":{"message":"No available providers match the 'only' filter: anthropic. Available providers are: bedrock, vertexAnthropic"}}"#.to_owned(),
    ] {
        assert_eq!(
            turn_failure_hint(&message),
            Some(TurnFailureHint::ModelUnsupported),
            "{message}"
        );
    }
}
