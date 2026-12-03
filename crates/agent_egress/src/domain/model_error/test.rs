use super::*;

fn parsed(answer: &ModelErrorAnswer) -> Value {
    serde_json::from_str(&answer.body).expect("JSON")
}

/// Every answer is Anthropic's error envelope, with our code beside it.
#[test]
fn every_code_is_an_anthropic_error_envelope() {
    for code in [
        ModelErrorCode::OutOfCredit,
        ModelErrorCode::RateLimited,
        ModelErrorCode::TimedOut,
        ModelErrorCode::TooLong,
        ModelErrorCode::ProviderDown,
        ModelErrorCode::ModelRefused,
        ModelErrorCode::NotOffered,
        ModelErrorCode::NotBillable,
    ] {
        let body = parsed(&code.answer());
        assert_eq!(body["type"], "error");
        assert!(
            body["error"]["type"]
                .as_str()
                .is_some_and(|kind| kind.ends_with("_error"))
        );
        assert_eq!(body["error"]["message"], code.message());
        assert_eq!(body["error"]["code"], code.as_str());
    }
}

#[test]
fn out_of_credit_reads_like_the_in_process_text() {
    let answer = ModelErrorCode::OutOfCredit.answer();
    assert_eq!(answer.status, 402);
    assert_eq!(
        parsed(&answer)["error"]["message"],
        "There isn't enough credit left for this request. Add credits, or pick a less expensive model."
    );
}

/// A provider's own body never passes through, whatever it says.
#[test]
fn upstream_bodies_are_replaced() {
    let raw = r#"{"error":{"message":"gateway acct 123 rate exceeded","type":"rate_limit_error"}}"#;
    let answer = from_upstream(429, raw);
    assert_eq!(answer.status, 429);
    assert_eq!(answer.code, ModelErrorCode::RateLimited);
    assert!(!answer.body.contains("acct 123"));

    let answer = from_upstream(500, "<html>Internal Server Error</html>");
    assert_eq!(answer.status, 500);
    assert_eq!(answer.code, ModelErrorCode::ProviderDown);
    assert!(!answer.body.contains("html"));
}

#[test]
fn upstream_statuses_map_to_codes() {
    assert_eq!(from_upstream(529, "").code, ModelErrorCode::ProviderDown);
    assert_eq!(from_upstream(529, "").status, 529);
    assert_eq!(from_upstream(504, "").code, ModelErrorCode::TimedOut);
    assert_eq!(from_upstream(408, "").status, 504);
    assert_eq!(from_upstream(401, "").code, ModelErrorCode::ProviderDown);
    assert_eq!(
        from_upstream(400, "bad tool schema").code,
        ModelErrorCode::ModelRefused
    );
    // Our gateway out of its own balance is an outage, never the person's
    // credit.
    assert_eq!(
        from_upstream(402, r#"{"error":{"type":"insufficient_funds"}}"#).code,
        ModelErrorCode::ProviderDown
    );
}

/// A context overflow keeps Anthropic's wording, so the agent compacts.
#[test]
fn a_context_overflow_keeps_the_compacting_wording() {
    let answer = from_upstream(
        400,
        r#"{"error":{"message":"prompt is too long: 250000 tokens > 200000 maximum"}}"#,
    );
    assert_eq!(answer.status, 413);
    assert_eq!(answer.code, ModelErrorCode::TooLong);
    assert!(
        parsed(&answer)["error"]["message"]
            .as_str()
            .is_some_and(|message| message.starts_with("prompt is too long"))
    );
}
