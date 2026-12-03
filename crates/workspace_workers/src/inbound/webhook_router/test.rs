//! Who may manage a webhook, and how a call becomes a run's `input`.

use axum::http::HeaderValue;
use bot_id::BotId;
use macro_user_id::user_id::MacroUserIdStr;
use model_user::UserContext;

use super::*;
use crate::domain::webhook::service::parsed_body;
use serde_json::json;

fn person(origin: CredentialOrigin, agent_id: Option<BotId>) -> MacroUserAuthentication {
    MacroUserAuthentication {
        origin,
        agent_id,
        agent_via: None,
        routine_id: None,
        routine_run_id: None,
        macro_user_id: MacroUserIdStr::try_from("macro|alice@test.com".to_owned()).unwrap(),
        user_context: UserContext::default(),
    }
}

#[test]
fn only_a_signed_in_person_manages_a_webhook() {
    assert!(manager(&person(CredentialOrigin::Session, None)).is_ok());
    for away in [
        person(CredentialOrigin::Session, Some(BotId::TEST_A)),
        person(CredentialOrigin::MacroApiJwt, None),
        person(CredentialOrigin::UserApiKey, None),
        person(CredentialOrigin::Internal, None),
        person(CredentialOrigin::Bot, None),
        person(CredentialOrigin::Harness, None),
    ] {
        assert!(
            matches!(manager(&away), Err(WorkersApiError(WorkerError::Forbidden))),
            "{:?} with agent {:?}",
            away.origin,
            away.agent_id
        );
    }
}

#[test]
fn headers_keep_signatures_and_drop_cookies() {
    let mut headers = HeaderMap::new();
    headers.insert("X-Signature", HeaderValue::from_static("sha256=abc"));
    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("Bearer sender"),
    );
    headers.insert(header::COOKIE, HeaderValue::from_static("session=secret"));
    headers.append("x-tag", HeaderValue::from_static("a"));
    headers.append("x-tag", HeaderValue::from_static("b"));

    let kept = input_headers(&headers);

    assert_eq!(kept.get("x-signature"), Some(&json!("sha256=abc")));
    assert_eq!(kept.get("authorization"), Some(&json!("Bearer sender")));
    assert_eq!(kept.get("x-tag"), Some(&json!("a, b")));
    assert!(!kept.contains_key("cookie"));
}

#[test]
fn a_body_is_parsed_when_it_parses() {
    assert_eq!(
        parsed_body("application/json", r#"{"a":1}"#),
        json!({"a": 1})
    );
    assert_eq!(parsed_body("application/json", "{not json"), Value::Null);
    assert_eq!(parsed_body("text/plain", r#"[1,2]"#), json!([1, 2]));
    assert_eq!(parsed_body("text/plain", "hello"), Value::Null);
    assert_eq!(
        parsed_body("application/x-www-form-urlencoded", "a=1&b=two+words&a=3"),
        json!({"a": ["1", "3"], "b": "two words"})
    );
}

#[test]
fn only_the_allowed_content_types_are_taken() {
    let typed = |value: &'static str| {
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(value));
        media_type(&headers)
    };
    assert_eq!(
        typed("Application/JSON; charset=utf-8").as_deref(),
        Some("application/json")
    );
    assert_eq!(typed("text/plain").as_deref(), Some("text/plain"));
    assert_eq!(typed("multipart/form-data; boundary=x"), None);
    assert_eq!(typed("application/xml"), None);
    assert_eq!(media_type(&HeaderMap::new()), None);
}

#[test]
fn the_first_idempotency_header_names_the_call() {
    let mut headers = HeaderMap::new();
    assert_eq!(header_key(&headers), None);
    headers.insert("X-Event-Id", HeaderValue::from_static("evt_3"));
    assert_eq!(header_key(&headers).as_deref(), Some("evt_3"));
    headers.insert("X-Request-Id", HeaderValue::from_static("req_2"));
    assert_eq!(header_key(&headers).as_deref(), Some("req_2"));
    headers.insert("Idempotency-Key", HeaderValue::from_static("  key_1 "));
    assert_eq!(header_key(&headers).as_deref(), Some("key_1"));
    headers.insert("Idempotency-Key", HeaderValue::from_static("   "));
    assert_eq!(header_key(&headers).as_deref(), Some("req_2"));
}
