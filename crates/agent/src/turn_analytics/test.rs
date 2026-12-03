use super::*;
use crate::MeteringError;
use ai_usage::financial::FinancialError;

/// Our own refusals keep their reason through their real text.
#[test]
fn refusal_text_maps_to_its_reason() {
    for (error, reason) in [
        (
            MeteringError::PastStandardPrice("anthropic/claude-haiku-5-5".to_owned()),
            TurnFailureReason::TooLarge,
        ),
        (
            MeteringError::GatewayUnavailable,
            TurnFailureReason::ProviderError,
        ),
        (
            MeteringError::Financial(FinancialError::Busy),
            TurnFailureReason::Busy,
        ),
        (
            MeteringError::Unsupported,
            TurnFailureReason::ModelUnsupported,
        ),
        (
            MeteringError::Financial(FinancialError::InsufficientCredit),
            TurnFailureReason::NoCredit,
        ),
        (
            MeteringError::Financial(FinancialError::SpendLimitReached),
            TurnFailureReason::LimitReached,
        ),
    ] {
        assert_eq!(
            TurnFailureReason::from_message(&error.to_string()),
            reason,
            "{error}"
        );
    }
}

/// A provider's error status is the provider's; anything else is ours.
#[test]
fn provider_and_engine_errors_are_told_apart() {
    assert_eq!(
        TurnFailureReason::from_message(
            "CompletionError: HttpError: Invalid status code 529 Overloaded"
        ),
        TurnFailureReason::ProviderError
    );
    assert_eq!(
        TurnFailureReason::from_message(
            "the turn produced nothing for 300 seconds and was stopped"
        ),
        TurnFailureReason::EngineError
    );
}

/// The turn's own refusals before any call keep their reason too.
#[test]
fn turn_refusals_map_to_reasons() {
    assert_eq!(
        TurnFailureReason::from_message(
            "This message is too long. Split it into smaller messages or attach it as a file."
        ),
        TurnFailureReason::TooLarge
    );
    assert_eq!(
        TurnFailureReason::from_message(
            "This agent runs on its Anthropic API key. Choose a Anthropic model."
        ),
        TurnFailureReason::ModelUnsupported
    );
}

/// Admission codes: credit, the limit, access, the model, and the rest.
#[test]
fn admission_codes_map_to_reasons() {
    for (code, reason) in [
        ("ai_allowance_exhausted", TurnFailureReason::NoCredit),
        ("ai_free_allowance_exhausted", TurnFailureReason::NoCredit),
        ("ai_overage_payment_failed", TurnFailureReason::NoCredit),
        ("ai_overage_limit_reached", TurnFailureReason::LimitReached),
        ("ai_support_no_budget", TurnFailureReason::NotAdmitted),
        ("ai_session_ended", TurnFailureReason::NotAdmitted),
        ("ai_platform_not_linked", TurnFailureReason::NotAdmitted),
        ("model_unavailable", TurnFailureReason::ModelUnsupported),
        ("model_access_denied", TurnFailureReason::NotAdmitted),
        ("ai_billing_unavailable", TurnFailureReason::EngineError),
    ] {
        assert_eq!(TurnFailureReason::from_code(code), reason, "{code}");
    }
}

/// The event has exactly the agreed keys: no text, no email.
#[test]
fn properties_carry_only_fixed_fields() {
    let record = TurnRecord {
        user: MacroUserIdStr::parse_from_str("macro|someone@example.com").unwrap(),
        feature: "agent_session",
        model: "anthropic/claude-sonnet-5.5".to_owned(),
        outcome: TurnOutcome::Failed,
        failure_reason: Some(TurnFailureReason::TooLarge),
        steps_done: true,
        duration: Duration::from_millis(1500),
    };
    let properties = record.properties();
    let mut keys: Vec<_> = properties.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "duration_ms",
            "failure_reason",
            "feature",
            "model",
            "outcome",
            "steps_done"
        ]
    );
    assert_eq!(properties["outcome"], "failed");
    assert_eq!(properties["failure_reason"], "too_large");
    assert_eq!(properties["duration_ms"], 1500);
    assert!(
        !Value::Object(properties)
            .to_string()
            .contains("example.com")
    );
}

/// A finished turn without a failure sends no reason.
#[test]
fn success_has_no_reason() {
    let record = TurnRecord {
        user: MacroUserIdStr::parse_from_str("macro|someone@example.com").unwrap(),
        feature: "agent_session",
        model: "zai/glm-5.3".to_owned(),
        outcome: TurnOutcome::Succeeded,
        failure_reason: None,
        steps_done: false,
        duration: Duration::from_millis(10),
    };
    assert!(!record.properties().contains_key("failure_reason"));
}

/// Each metering refusal has one fixed analytics kind.
#[test]
fn metering_refusals_have_fixed_kinds() {
    for (error, kind) in [
        (
            MeteringError::PastStandardPrice("x".to_owned()),
            "past_standard_price",
        ),
        (MeteringError::GatewayUnavailable, "gateway_unavailable"),
        (MeteringError::Unsupported, "model_unsupported"),
        (MeteringError::Unpriced("x".to_owned()), "model_unsupported"),
        (
            MeteringError::Financial(FinancialError::InsufficientCredit),
            "no_credit",
        ),
        (
            MeteringError::Financial(FinancialError::SpendLimitReached),
            "limit_reached",
        ),
        (
            MeteringError::Financial(FinancialError::FundingDenied),
            "financial_refused",
        ),
        (MeteringError::Stopped, "engine_refused"),
    ] {
        assert_eq!(error.refusal_kind(), kind, "{error}");
    }
}

/// A runtime's JSON-RPC error reads by its `data`: an object's `code`, a
/// string's text, or, with neither, the message.
#[test]
fn runtime_errors_map_by_code_then_text() {
    let credit = json!({ "code": "ai_allowance_exhausted", "retryable": false });
    assert_eq!(
        TurnFailureReason::from_error("no credit", Some(&credit)),
        TurnFailureReason::NoCredit
    );
    let unavailable = json!({ "code": "model_unavailable", "retryable": true });
    assert_eq!(
        TurnFailureReason::from_error("gone", Some(&unavailable)),
        TurnFailureReason::ModelUnsupported
    );
    // An object without a code, or with one we do not know, is ours.
    assert_eq!(
        TurnFailureReason::from_error("This message is too long.", Some(&json!({}))),
        TurnFailureReason::EngineError
    );
    let past = json!(
        MeteringError::PastStandardPrice("anthropic/claude-haiku-5-5".to_owned()).to_string()
    );
    assert_eq!(
        TurnFailureReason::from_error("Internal error", Some(&past)),
        TurnFailureReason::TooLarge
    );
    assert_eq!(
        TurnFailureReason::from_error(
            "This message is too long. Split it into smaller messages or attach it as a file.",
            None
        ),
        TurnFailureReason::TooLarge
    );
    assert_eq!(
        TurnFailureReason::from_error(
            "Internal error",
            Some(&json!(
                "the turn produced nothing for 300 seconds and was stopped"
            ))
        ),
        TurnFailureReason::EngineError
    );
    // The session's own stops of a stuck or looping turn.
    for code in ["turn_timed_out", "turn_runaway"] {
        assert_eq!(
            TurnFailureReason::from_error("stopped", Some(&json!({ "code": code }))),
            TurnFailureReason::Stalled
        );
    }
    assert_eq!(TurnFailureReason::Stalled.name(), "stalled");
    assert_eq!(TurnFailureReason::Disconnected.name(), "disconnected");
}
